use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use chrono::Utc;
use solaris_core_ir::{
    AspectPreset, AudioSettings, CaptionBlock, CaptionPreset, CaptionWord, Clip, ClipKind,
    CommandMeta, GfxInstance, MediaAsset, MediaIntelligenceManifest, MediaKind, Project,
    ProjectEngine, TimelineCommand, TranscriptWord, Transform2D,
};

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
        intelligence: Arc::new(MediaIntelligenceManifest {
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
    let mut project = Project::new_default("bench_project", AspectPreset::Landscape16x9);
    for idx in 0..asset_count {
        project.media_pool.push(build_analyzed_asset(idx));
    }
    project
}

fn bench_100_edits_on_rich_project() {
    let project = build_rich_project(20);
    let mut engine = ProjectEngine::new(project);
    let meta = CommandMeta::default();

    // Seed initial clip to edit 100 times
    let seed = Clip {
        id: "c_bench".to_string(),
        label: "Bench Clip".to_string(),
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
    };
    engine
        .apply(
            TimelineCommand::PlaceClip {
                track_id: "v1".to_string(),
                clip: seed,
            },
            meta.clone(),
        )
        .expect("seed clip");

    reset_counters();
    let start = Instant::now();
    for i in 0..100 {
        let (_res, _event) = engine
            .apply(
                TimelineCommand::TrimClip {
                    track_id: "v1".to_string(),
                    clip_id: "c_bench".to_string(),
                    new_start_sec: Some((i % 5) as f64 * 0.1),
                    new_duration_sec: Some(10.0 + (i % 10) as f64 * 0.25),
                    new_source_in_sec: None,
                },
                meta.clone(),
            )
            .expect("trim clip");
    }
    let elapsed_apply = start.elapsed();
    let (allocs_apply, bytes_apply) = read_counters();

    reset_counters();
    let start_undo = Instant::now();
    for _ in 0..20 {
        let _event = engine.undo().expect("undo");
    }
    for _ in 0..20 {
        let _event = engine.redo().expect("redo");
    }
    let elapsed_undo_redo = start_undo.elapsed();
    let (allocs_ur, bytes_ur) = read_counters();

    println!(
        "[core-ir] 100 edits (20 analyzed assets, 10k peaks + 1k words each): {:.2} ms | allocs={} | bytes={:.2} MiB",
        elapsed_apply.as_secs_f64() * 1000.0,
        allocs_apply,
        bytes_apply as f64 / (1024.0 * 1024.0)
    );
    println!(
        "[core-ir] 20 undos + 20 redos (same project): {:.2} ms | allocs={} | bytes={:.2} MiB",
        elapsed_undo_redo.as_secs_f64() * 1000.0,
        allocs_ur,
        bytes_ur as f64 / (1024.0 * 1024.0)
    );
}

fn bench_50_file_bulk_import() {
    let project = build_rich_project(20);
    let mut engine = ProjectEngine::new(project);
    let meta = CommandMeta::default();

    let commands: Vec<TimelineCommand> = (0..50)
        .map(|i| TimelineCommand::AddMedia {
            asset: MediaAsset {
                id: format!("bulk-{i:03}"),
                name: format!("bulk_{i:03}.mp4"),
                kind: MediaKind::Video,
                role_hint: "b_roll".to_string(),
                path: format!("/tmp/bulk_{i:03}.mp4"),
                added_at: Utc::now(),
                intelligence: Arc::new(MediaIntelligenceManifest::default()),
            },
        })
        .collect();

    reset_counters();
    let start = Instant::now();
    let (_res, _event) = engine
        .apply(
            TimelineCommand::Batch {
                commands,
                summary: Some("imported 50 media files".to_string()),
            },
            meta,
        )
        .expect("batched import");
    let elapsed = start.elapsed();
    let (allocs, bytes) = read_counters();

    println!(
        "[core-ir] 50-file batched import (onto 20-asset project): {:.2} ms | allocs={} | bytes={:.2} MiB",
        elapsed.as_secs_f64() * 1000.0,
        allocs,
        bytes as f64 / (1024.0 * 1024.0)
    );
}

fn bench_multitrack_gfx_and_caption_edits() {
    let project = build_rich_project(20);
    let mut engine = ProjectEngine::new(project);
    let meta = CommandMeta::default();

    // Populate G1 with 5 inline-HTML GFX clips (~120 KiB each)
    let large_html_template = format!(
        "<div class=\"clip\">{}</div>",
        "<span>overlay</span>".repeat(6_000)
    );
    for idx in 0..5 {
        engine
            .apply(
                TimelineCommand::PlaceGfx {
                    track_id: "g1".to_string(),
                    clip_id: format!("gfx_{idx}"),
                    label: format!("Overlay {idx}"),
                    start_sec: idx as f64 * 4.0,
                    duration_sec: 3.5,
                    gfx: GfxInstance {
                        asset_id: None,
                        props: serde_json::json!({ "index": idx }),
                        inline_html: Some(Arc::new(large_html_template.clone())),
                        motion_assertions: Vec::new(),
                    },
                },
                meta.clone(),
            )
            .expect("seed gfx");
    }

    // Populate T1 with 10 caption clips (200 words each)
    for idx in 0..10 {
        let words: Vec<CaptionWord> = (0..200)
            .map(|w| CaptionWord {
                text: format!("cap_{idx}_{w}"),
                start_sec: idx as f64 * 5.0 + w as f64 * 0.02,
                end_sec: idx as f64 * 5.0 + w as f64 * 0.02 + 0.015,
            })
            .collect();
        engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "t1".to_string(),
                    clip: Clip {
                        id: format!("cap_{idx}"),
                        label: format!("Caption {idx}"),
                        start_sec: idx as f64 * 5.0,
                        duration_sec: 4.5,
                        source_in_sec: 0.0,
                        transform: Transform2D::default(),
                        audio: AudioSettings::default(),
                        payload: ClipKind::Caption {
                            caption: CaptionBlock {
                                words: Arc::new(words),
                                preset: CaptionPreset::NeonGlow,
                                font_family: "Sora".to_string(),
                                highlight_color: "#F7B733".to_string(),
                            },
                        },
                        transition_in: None,
                        playback_rate: None,
                        speed_ramp: None,
                    },
                },
                meta.clone(),
            )
            .expect("seed caption");
    }

    // Seed V1 clip to trim while G1 and T1 carry heavy payloads
    engine
        .apply(
            TimelineCommand::PlaceClip {
                track_id: "v1".to_string(),
                clip: Clip {
                    id: "v1_main".to_string(),
                    label: "Main A-Roll".to_string(),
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
            meta.clone(),
        )
        .expect("seed v1");

    reset_counters();
    let start = Instant::now();
    for i in 0..50 {
        engine
            .apply(
                TimelineCommand::TrimClip {
                    track_id: "v1".to_string(),
                    clip_id: "v1_main".to_string(),
                    new_start_sec: Some((i % 4) as f64 * 0.1),
                    new_duration_sec: Some(12.0 + (i % 5) as f64 * 0.2),
                    new_source_in_sec: None,
                },
                meta.clone(),
            )
            .expect("trim v1");
        engine
            .apply(
                TimelineCommand::UpdateGfxProps {
                    track_id: "g1".to_string(),
                    clip_id: "gfx_0".to_string(),
                    props: serde_json::json!({ "index": i }),
                },
                meta.clone(),
            )
            .expect("update gfx props");
    }
    for _ in 0..20 {
        engine.undo().expect("undo");
    }
    for _ in 0..20 {
        engine.redo().expect("redo");
    }
    let elapsed = start.elapsed();
    let (allocs, bytes) = read_counters();

    println!(
        "[core-ir] multi-track GFX (5x120KiB HTML) + captions (10x200 words) 100 edits + 20 undo/redo: {:.2} ms | allocs={} | bytes={:.2} MiB",
        elapsed.as_secs_f64() * 1000.0,
        allocs,
        bytes as f64 / (1024.0 * 1024.0)
    );
}

fn main() {
    bench_100_edits_on_rich_project();
    bench_50_file_bulk_import();
    bench_multitrack_gfx_and_caption_edits();
}
