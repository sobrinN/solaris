use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use serde_json::{Value, json};
use solaris_core_ir::{
    AspectPreset, AudioSettings, BrandPlaybook, Clip, ClipKind, LogLevel, MediaAsset,
    MediaIntelligenceManifest, MediaKind, Project, SwarmRunState, TranscriptWord, Transform2D,
};
use tokio_util::sync::CancellationToken;

use super::{
    REFINE_TRANSCRIBE_CONCURRENCY, SWARM_TRANSCRIBE_CONCURRENCY, collect_document_excerpts,
    prepare_director_media, transcribe_media_batch,
};
use crate::advisor::ModelAdvisor;
use crate::backend::{KeyframeResult, SolarisBackend};
use crate::error::AgentError;
use crate::openrouter::{ContentPart, InputAudioPayload, MediaUrlRef};
use crate::swarm::inspector::{InspectorLoopOptions, run_inspector_qa_loop_tracked};
use crate::swarm::llm::build_openrouter_director_plan;
use crate::swarm::request::SwarmRunMode;
use crate::swarm::test_support::{
    InMemBackend, chat_reply, local_request, offline_client, spawn_openrouter_stub,
    spawn_openrouter_stub_recording, stub_client,
};
use crate::swarm::{SwarmRunRequest, run_swarm};

const DIRECTOR_PLAN_JSON: &str = r##"{
  "hook_summary": "Fast multi-asset cut",
  "target_duration_sec": 12.0,
  "art_direction": "Crisp editorial",
  "spine_notes": "Cut A-roll cleanly",
  "broll_notes": "Overlay B-roll",
  "grade_notes": "Warm grade",
  "captions_notes": "Editorial serif captions",
  "gfx_notes": "Clean lower-third",
  "mix_notes": "Normalize -14 LUFS",
  "burned_in_subtitles": false,
  "burned_in_subtitle_region": "none",
  "subject_safe_regions": "center",
  "footage_palette": ["#112233", "#445566"],
  "scenes": []
}"##;

const REFINE_TWO_ROLES_PLAN: &str = r#"{
  "summary": "Polish grade and captions.",
  "target_roles": ["grade", "caps"],
  "role_instructions": {
    "grade": "Lift contrast slightly.",
    "caps": "Tighten caption cadence."
  }
}"#;

const REFINE_EMPTY_PLAN: &str = r#"{
  "summary": "No changes needed.",
  "target_roles": [],
  "role_instructions": {}
}"#;

fn sample_words(prefix: &str) -> Vec<TranscriptWord> {
    vec![
        TranscriptWord {
            word: format!("{prefix}_one"),
            start_sec: 0.0,
            end_sec: 0.4,
        },
        TranscriptWord {
            word: format!("{prefix}_two"),
            start_sec: 0.5,
            end_sec: 0.9,
        },
        TranscriptWord {
            word: format!("{prefix}_three"),
            start_sec: 1.0,
            end_sec: 1.4,
        },
    ]
}

fn make_asset(
    id: &str,
    name: &str,
    kind: MediaKind,
    role_hint: &str,
    has_audio: bool,
) -> MediaAsset {
    MediaAsset {
        id: id.to_string(),
        name: name.to_string(),
        kind,
        role_hint: role_hint.to_string(),
        path: format!("/media/{id}"),
        added_at: Utc::now(),
        intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
            analyzed: true,
            duration_sec: 8.0,
            has_audio,
            ..MediaIntelligenceManifest::default()
        }),
    }
}

fn add_v1_clip(project: &mut Project, media_id: &str) {
    let track = std::sync::Arc::make_mut(
        project
            .tracks
            .iter_mut()
            .find(|t| t.id == "v1")
            .expect("v1 track"),
    );
    track.clips.push(Clip {
        id: format!("clip-{media_id}"),
        label: media_id.to_string(),
        start_sec: 0.0,
        duration_sec: 4.0,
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
    });
}

fn multi_asset_director_project() -> (Project, Arc<InMemBackend>) {
    let mut project = Project::new_default("director-multi", AspectPreset::Vertical9x16);
    let mut media = Vec::new();
    for i in 0..3 {
        media.push(make_asset(
            &format!("doc-{i}"),
            &format!("brief-{i}.md"),
            MediaKind::Document,
            "document",
            false,
        ));
    }
    for i in 0..3 {
        let mut v = make_asset(
            &format!("vid-{i}"),
            &format!("clip-{i}.mp4"),
            MediaKind::Video,
            if i == 0 { "a_roll" } else { "b_roll" },
            true,
        );
        std::sync::Arc::make_mut(&mut v.intelligence).transcript = sample_words(&format!("vid{i}"));
        media.push(v);
    }
    for i in 0..4 {
        media.push(make_asset(
            &format!("img-{i}"),
            &format!("still-{i}.png"),
            MediaKind::Image,
            "b_roll",
            false,
        ));
    }
    let mut vo = make_asset("vo-0", "voiceover.wav", MediaKind::Audio, "voiceover", true);
    std::sync::Arc::make_mut(&mut vo.intelligence).transcript = sample_words("vo");
    media.push(vo);
    project.media_pool = media;

    let backend = InMemBackend::with_delays(
        project.clone(),
        Vec::new(),
        Duration::ZERO,
        Duration::from_millis(80),
    );
    {
        let mut docs = backend.doc_excerpts.lock().unwrap();
        for i in 0..3 {
            docs.insert(format!("doc-{i}"), format!("Document excerpt {i}"));
        }
        let mut proxies = backend.video_proxies.lock().unwrap();
        proxies.insert("vid-0".to_string(), Some("UFJPWFlfMA==".to_string()));
        let mut kfs = backend.keyframes_by_id.lock().unwrap();
        for i in 0..3 {
            kfs.insert(
                format!("vid-{i}"),
                vec![
                    KeyframeResult {
                        time_sec: 0.4,
                        png_base64: format!("vid{i}_kf0"),
                    },
                    KeyframeResult {
                        time_sec: 3.6,
                        png_base64: format!("vid{i}_kf1"),
                    },
                    KeyframeResult {
                        time_sec: 6.8,
                        png_base64: format!("vid{i}_kf2"),
                    },
                ],
            );
        }
        let mut imgs = backend.images_by_id.lock().unwrap();
        for i in 0..4 {
            imgs.insert(
                format!("img-{i}"),
                ("image/jpeg".to_string(), format!("img_b64_{i}")),
            );
        }
        let mut aud = backend.audio_by_id.lock().unwrap();
        aud.insert(
            "vo-0".to_string(),
            ("mp3".to_string(), "vo_audio_b64".to_string()),
        );
    }
    (project, backend)
}

#[tokio::test]
async fn run_swarm_transcribes_four_speech_clips_concurrently_with_ordered_logs_and_monotonic_progress()
 {
    let mut project = Project::new_default("stt-swarm", AspectPreset::Vertical9x16);
    project.media_pool = (0..5)
        .map(|i| {
            make_asset(
                &format!("speech-{i}"),
                &format!("talk-{i}.mp4"),
                MediaKind::Video,
                "a_roll",
                true,
            )
        })
        .collect();
    let pid = project.id.clone();

    let backend = InMemBackend::new(project, Vec::new());
    {
        let mut delays = backend.transcribe_delays_by_id.lock().unwrap();
        // Reverse finish order: speech-3 finishes first, speech-0 finishes last.
        delays.insert("speech-0".to_string(), Duration::from_millis(160));
        delays.insert("speech-1".to_string(), Duration::from_millis(120));
        delays.insert("speech-2".to_string(), Duration::from_millis(80));
        delays.insert("speech-3".to_string(), Duration::from_millis(40));
        let mut words = backend.transcribe_words.lock().unwrap();
        for i in 0..4 {
            words.insert(format!("speech-{i}"), sample_words(&format!("s{i}")));
        }
    }

    let progresses = Arc::new(Mutex::new(Vec::<f32>::new()));
    let progresses_cb = Arc::clone(&progresses);

    let start = Instant::now();
    let status = run_swarm(
        backend.clone(),
        offline_client(),
        Arc::new(ModelAdvisor::new(offline_client())),
        pid,
        "run-stt-concurrent".to_string(),
        local_request("Edit a fast hook reel"),
        CancellationToken::new(),
        move |s| {
            progresses_cb.lock().unwrap().push(s.progress);
        },
    )
    .await;
    let elapsed = start.elapsed();

    assert_eq!(status.state, SwarmRunState::Completed);
    assert_eq!(
        backend.transcribe_max_in_flight.load(Ordering::SeqCst),
        SWARM_TRANSCRIBE_CONCURRENCY,
        "all 4 speech clips must transcribe concurrently (would be 1 if serial)"
    );
    // Serial would be 160 + 120 + 80 + 40 = 400ms; concurrent should be near 160ms.
    assert!(
        elapsed < Duration::from_millis(320),
        "expected concurrent transcription (~160ms), took {elapsed:?}"
    );

    // 5th speech clip must be skipped by the 4-asset cap.
    let transcribed = backend.transcribed.lock().unwrap().clone();
    assert_eq!(transcribed.len(), 4);
    assert!(!transcribed.contains(&"speech-4".to_string()));

    // Per-asset swarm logs must appear strictly in original media_pool order.
    let stt_logs: Vec<String> = backend
        .logs
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e.message.starts_with("Transcribed "))
        .map(|e| e.message.clone())
        .collect();
    assert_eq!(
        stt_logs,
        vec![
            "Transcribed 3 word(s) for media speech-0",
            "Transcribed 3 word(s) for media speech-1",
            "Transcribed 3 word(s) for media speech-2",
            "Transcribed 3 word(s) for media speech-3",
        ]
    );

    // Progress must advance monotonically across [0.07, 0.12].
    let observed = progresses.lock().unwrap().clone();
    for pair in observed.windows(2) {
        assert!(
            pair[1] >= pair[0],
            "progress regressed: {} -> {}",
            pair[0],
            pair[1]
        );
    }
    let stt_band: Vec<f32> = observed
        .into_iter()
        .filter(|&p| (0.07..=0.1201).contains(&p))
        .collect();
    assert!(
        stt_band.len() >= 5,
        "expected initial 0.07 + 4 task completions in [0.07, 0.12], got {stt_band:?}"
    );
}

#[tokio::test]
async fn run_refinement_transcribes_three_speech_clips_concurrently_with_ordered_logs() {
    let mut project = Project::new_default("stt-refine", AspectPreset::Vertical9x16);
    project.media_pool = (0..4)
        .map(|i| {
            make_asset(
                &format!("clip-{i}"),
                &format!("clip-{i}.mp4"),
                MediaKind::Video,
                "a_roll",
                true,
            )
        })
        .collect();
    add_v1_clip(&mut project, "clip-0");
    let pid = project.id.clone();

    let backend = InMemBackend::new(project, Vec::new());
    {
        let mut delays = backend.transcribe_delays_by_id.lock().unwrap();
        delays.insert("clip-0".to_string(), Duration::from_millis(140));
        delays.insert("clip-1".to_string(), Duration::from_millis(100));
        delays.insert("clip-2".to_string(), Duration::from_millis(60));
        let mut words = backend.transcribe_words.lock().unwrap();
        for i in 0..3 {
            words.insert(format!("clip-{i}"), sample_words(&format!("r{i}")));
        }
    }

    let base = spawn_openrouter_stub(vec![chat_reply(REFINE_EMPTY_PLAN)]).await;
    let client = stub_client(base);
    let req = SwarmRunRequest {
        mode: SwarmRunMode::Refine,
        prompt: "Add captions to the speaker clips".to_string(),
        skip_qa: true,
        ..local_request("Add captions to the speaker clips")
    };

    let start = Instant::now();
    let status = run_swarm(
        backend.clone(),
        client.clone(),
        Arc::new(ModelAdvisor::new(client)),
        pid,
        "run-refine-stt".to_string(),
        req,
        CancellationToken::new(),
        |_| {},
    )
    .await;
    let elapsed = start.elapsed();

    assert_eq!(status.state, SwarmRunState::Completed);
    assert_eq!(
        backend.transcribe_max_in_flight.load(Ordering::SeqCst),
        REFINE_TRANSCRIBE_CONCURRENCY,
        "all 3 refinement speech clips must transcribe concurrently"
    );
    // Serial would be 140 + 100 + 60 = 300ms; concurrent should be near 140ms.
    assert!(
        elapsed < Duration::from_millis(260),
        "expected concurrent refinement transcription (~140ms), took {elapsed:?}"
    );

    let transcribed = backend.transcribed.lock().unwrap().clone();
    assert_eq!(transcribed.len(), 3);
    assert!(!transcribed.contains(&"clip-3".to_string()));

    let stt_logs: Vec<String> = backend
        .logs
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e.message.starts_with("Transcribed "))
        .map(|e| e.message.clone())
        .collect();
    assert_eq!(
        stt_logs,
        vec![
            "Transcribed 3 word(s) for media clip-0",
            "Transcribed 3 word(s) for media clip-1",
            "Transcribed 3 word(s) for media clip-2",
        ]
    );
}

#[tokio::test]
async fn transcription_partial_failure_isolates_error_and_cancellation_aborts_immediately() {
    // Part A: partial failure in run_swarm does not cancel siblings and preserves log order.
    let mut project = Project::new_default("stt-partial", AspectPreset::Vertical9x16);
    project.media_pool = (0..4)
        .map(|i| {
            make_asset(
                &format!("m{i}"),
                &format!("m{i}.mp4"),
                MediaKind::Video,
                "a_roll",
                true,
            )
        })
        .collect();
    let pid = project.id.clone();
    let backend = InMemBackend::with_delays(
        project,
        Vec::new(),
        Duration::from_millis(40),
        Duration::ZERO,
    );
    backend
        .transcribe_failures
        .lock()
        .unwrap()
        .insert("m1".to_string());
    {
        let mut words = backend.transcribe_words.lock().unwrap();
        words.insert("m0".to_string(), sample_words("w0"));
        words.insert("m2".to_string(), sample_words("w2"));
        words.insert("m3".to_string(), sample_words("w3"));
    }

    let status = run_swarm(
        backend.clone(),
        offline_client(),
        Arc::new(ModelAdvisor::new(offline_client())),
        pid,
        "run-partial".to_string(),
        local_request("Edit reel"),
        CancellationToken::new(),
        |_| {},
    )
    .await;
    assert_eq!(status.state, SwarmRunState::Completed);

    let stt_entries: Vec<(LogLevel, String)> = backend
        .logs
        .lock()
        .unwrap()
        .iter()
        .filter(|e| {
            e.message.starts_with("Transcribed ")
                || e.message.starts_with("Stage-1 auto-transcribe failed")
        })
        .map(|e| (e.level, e.message.clone()))
        .collect();
    assert_eq!(stt_entries.len(), 4);
    assert_eq!(
        stt_entries[0],
        (
            LogLevel::Info,
            "Transcribed 3 word(s) for media m0".to_string()
        )
    );
    assert_eq!(stt_entries[1].0, LogLevel::Warn);
    assert!(stt_entries[1].1.contains("for m1:"));
    assert_eq!(
        stt_entries[2],
        (
            LogLevel::Info,
            "Transcribed 3 word(s) for media m2".to_string()
        )
    );
    assert_eq!(
        stt_entries[3],
        (
            LogLevel::Info,
            "Transcribed 3 word(s) for media m3".to_string()
        )
    );

    // Part B: immediate cancellation aborts long-running in-flight transcription tasks promptly.
    let mut slow_project = Project::new_default("stt-cancel", AspectPreset::Vertical9x16);
    slow_project.media_pool = (0..4)
        .map(|i| {
            make_asset(
                &format!("slow-{i}"),
                &format!("slow-{i}.mp4"),
                MediaKind::Video,
                "a_roll",
                true,
            )
        })
        .collect();
    let slow_pid = slow_project.id.clone();
    let slow_backend = InMemBackend::with_delays(
        slow_project,
        Vec::new(),
        Duration::from_secs(5),
        Duration::ZERO,
    );
    let cancel = CancellationToken::new();
    let canceller = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        canceller.cancel();
    });

    let start = Instant::now();
    let cancelled_status = run_swarm(
        slow_backend,
        offline_client(),
        Arc::new(ModelAdvisor::new(offline_client())),
        slow_pid,
        "run-cancel".to_string(),
        local_request("Edit reel"),
        cancel,
        |_| {},
    )
    .await;
    assert_eq!(cancelled_status.state, SwarmRunState::Cancelled);
    assert!(
        start.elapsed() < Duration::from_millis(500),
        "cancellation took too long: {:?}",
        start.elapsed()
    );
}

#[tokio::test]
async fn director_media_prep_runs_concurrently_matches_serial_payload_and_preserves_video0_fallback()
 {
    let (project, backend) = multi_asset_director_project();
    let backend_dyn: Arc<dyn SolarisBackend> = backend.clone();
    let (base, recorded) =
        spawn_openrouter_stub_recording(vec![chat_reply(DIRECTOR_PLAN_JSON)]).await;
    let client = stub_client(base);
    let cancel = CancellationToken::new();

    let start = Instant::now();
    let (plan, shared_docs) = build_openrouter_director_plan(
        &backend_dyn,
        &client,
        "stub/director",
        &[],
        &[],
        &[],
        true,
        true,
        true,
        false,
        false,
        12.0,
        "run-dir-prep",
        &project,
        &BrandPlaybook::solaris_default(),
        &[],
        "Create a punchy montage",
        None,
        None,
        &cancel,
    )
    .await
    .expect("director plan succeeds");
    let elapsed = start.elapsed();

    assert_eq!(plan.hook_summary, "Fast multi-asset cut");
    assert_eq!(shared_docs.len(), 3);
    // All 4 stages (3 docs + 3 videos + 4 images + 1 audio = 11 tasks) must overlap concurrently.
    let peak = backend.media_prep_max_in_flight.load(Ordering::SeqCst);
    assert!(
        peak >= 8,
        "expected all 4 media prep stages to overlap concurrently, peak in-flight was {peak}"
    );
    // Serial would be 11 * 80ms = 880ms; concurrent should finish near ~80-250ms.
    assert!(
        elapsed < Duration::from_millis(450),
        "expected concurrent Director media prep, took {elapsed:?}"
    );

    // Inspect exact captured HTTP request body for byte-identical user_json and ContentPart order.
    let bodies = recorded.lock().unwrap().clone();
    assert_eq!(bodies.len(), 1);
    let payload: Value = serde_json::from_str(&bodies[0]).expect("valid chat request JSON");
    let content = payload["messages"][1]["content"]
        .as_array()
        .expect("multipart content array");

    // Expected order:
    // [0] text (user_json)
    // [1] video_url (vid-0 native proxy)
    // [2..5] vid-1 keyframes (3)
    // [5..8] vid-2 keyframes (3)
    // [8..12] images img-0..img-3 (4)
    // [12] input_audio vo-0 (1)
    assert_eq!(content.len(), 13);
    assert_eq!(content[0]["type"], "text");
    let user_json_text = content[0]["text"].as_str().expect("user json text");
    let parsed_user: Value = serde_json::from_str(user_json_text).expect("valid user_json");
    assert_eq!(
        parsed_user["attached_documents"],
        json!([
            { "id": "doc-0", "name": "brief-0.md", "excerpt": "Document excerpt 0" },
            { "id": "doc-1", "name": "brief-1.md", "excerpt": "Document excerpt 1" },
            { "id": "doc-2", "name": "brief-2.md", "excerpt": "Document excerpt 2" },
        ])
    );

    assert_eq!(content[1]["type"], "video_url");
    assert_eq!(
        content[1]["video_url"]["url"],
        "data:video/mp4;base64,UFJPWFlfMA=="
    );
    let expected_image_urls = [
        "data:image/png;base64,vid1_kf0",
        "data:image/png;base64,vid1_kf1",
        "data:image/png;base64,vid1_kf2",
        "data:image/png;base64,vid2_kf0",
        "data:image/png;base64,vid2_kf1",
        "data:image/png;base64,vid2_kf2",
        "data:image/jpeg;base64,img_b64_0",
        "data:image/jpeg;base64,img_b64_1",
        "data:image/jpeg;base64,img_b64_2",
        "data:image/jpeg;base64,img_b64_3",
    ];
    for (offset, expected_url) in expected_image_urls.iter().enumerate() {
        let part = &content[2 + offset];
        assert_eq!(part["type"], "image_url");
        assert_eq!(part["image_url"]["url"], *expected_url);
    }
    assert_eq!(content[12]["type"], "input_audio");
    assert_eq!(content[12]["input_audio"]["format"], "mp3");
    assert_eq!(content[12]["input_audio"]["data"], "vo_audio_b64");

    // Verify exact parity with serial execution for video-0 proxy fallback (Ok(None) and Err).
    let (project_fb, backend_fb) = multi_asset_director_project();
    backend_fb
        .video_proxies
        .lock()
        .unwrap()
        .insert("vid-0".to_string(), None);
    let prep_none = prepare_director_media(
        backend_fb.as_ref(),
        &project_fb,
        true,
        true,
        4 * 1024 * 1024,
        None,
        &cancel,
    )
    .await
    .expect("fallback on Ok(None)");
    assert!(!prep_none.attached_native_video);
    assert!(prep_none.attached_native_audio);
    assert_eq!(prep_none.video_parts.len(), 9);
    assert_eq!(
        serde_json::to_value(&prep_none.video_parts[0]).unwrap(),
        serde_json::to_value(ContentPart::ImageUrl {
            image_url: MediaUrlRef {
                url: "data:image/png;base64,vid0_kf0".to_string(),
            },
        })
        .unwrap()
    );
    assert_eq!(
        serde_json::to_value(&prep_none.audio_part).unwrap(),
        serde_json::to_value(Some(ContentPart::InputAudio {
            input_audio: InputAudioPayload {
                data: "vo_audio_b64".to_string(),
                format: "mp3".to_string(),
            },
        }))
        .unwrap()
    );

    backend_fb
        .video_proxy_failures
        .lock()
        .unwrap()
        .insert("vid-0".to_string());
    let prep_err = prepare_director_media(
        backend_fb.as_ref(),
        &project_fb,
        true,
        true,
        4 * 1024 * 1024,
        None,
        &cancel,
    )
    .await
    .expect("fallback on Err");
    assert!(!prep_err.attached_native_video);
    assert_eq!(
        serde_json::to_value(&prep_err.video_parts).unwrap(),
        serde_json::to_value(&prep_none.video_parts).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&prep_err.image_parts).unwrap(),
        serde_json::to_value(&prep_none.image_parts).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&prep_err.audio_part).unwrap(),
        serde_json::to_value(&prep_none.audio_part).unwrap()
    );
}

#[tokio::test]
async fn prepare_director_media_cancels_immediately() {
    let (project, _) = multi_asset_director_project();
    let slow_backend = InMemBackend::with_delays(
        project.clone(),
        Vec::new(),
        Duration::ZERO,
        Duration::from_secs(5),
    );
    let cancel = CancellationToken::new();
    let canceller = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        canceller.cancel();
    });

    let start = Instant::now();
    let res = prepare_director_media(
        slow_backend.as_ref(),
        &project,
        true,
        true,
        4 * 1024 * 1024,
        None,
        &cancel,
    )
    .await;
    assert!(matches!(res, Err(AgentError::Cancelled)));
    assert!(start.elapsed() < Duration::from_millis(500));
}

#[tokio::test]
async fn document_excerpts_read_at_most_once_per_run_across_director_workers_refine_and_inspector()
{
    // 1. Generate mode: Director + Razor + parallel specialists + Inspector QA.
    let (project, backend) = multi_asset_director_project();
    let pid = project.id.clone();
    let base =
        spawn_openrouter_stub(vec![chat_reply(DIRECTOR_PLAN_JSON), chat_reply("Done.")]).await;
    let client = stub_client(base);
    let req = SwarmRunRequest {
        prompt: "Build a 12s showcase reel".to_string(),
        allow_local_fallback: true,
        max_turns_per_worker: Some(1),
        skip_qa: false,
        mode: SwarmRunMode::Generate,
        ..local_request("Build a 12s showcase reel")
    };
    let status = run_swarm(
        backend.clone(),
        client.clone(),
        Arc::new(ModelAdvisor::new(client)),
        pid,
        "run-shared-docs-gen".to_string(),
        req,
        CancellationToken::new(),
        |_| {},
    )
    .await;
    assert_eq!(status.state, SwarmRunState::Completed);

    let counts = backend.doc_read_counts.lock().unwrap().clone();
    let total_reads: usize = counts.values().sum();
    assert_eq!(
        total_reads, 3,
        "expected 1 read per doc (3 total), got {counts:?}"
    );
    for i in 0..3 {
        assert_eq!(counts.get(&format!("doc-{i}")), Some(&1));
    }

    // 2. Refine mode: 2 refinement roles + Inspector QA.
    let (mut refine_proj, _) = multi_asset_director_project();
    add_v1_clip(&mut refine_proj, "vid-0");
    let refine_pid = refine_proj.id.clone();
    let refine_backend = InMemBackend::new(refine_proj, Vec::new());
    {
        let mut docs = refine_backend.doc_excerpts.lock().unwrap();
        for i in 0..3 {
            docs.insert(format!("doc-{i}"), format!("Refine doc {i}"));
        }
    }
    let refine_base = spawn_openrouter_stub(vec![
        chat_reply(REFINE_TWO_ROLES_PLAN),
        chat_reply("Refined."),
    ])
    .await;
    let refine_client = stub_client(refine_base);
    let refine_req = SwarmRunRequest {
        prompt: "Tighten grade and captions".to_string(),
        max_turns_per_worker: Some(1),
        skip_qa: false,
        mode: SwarmRunMode::Refine,
        ..local_request("Tighten grade and captions")
    };
    let refine_status = run_swarm(
        refine_backend.clone(),
        refine_client.clone(),
        Arc::new(ModelAdvisor::new(refine_client)),
        refine_pid,
        "run-shared-docs-refine".to_string(),
        refine_req,
        CancellationToken::new(),
        |_| {},
    )
    .await;
    assert_eq!(refine_status.state, SwarmRunState::Completed);

    let refine_counts = refine_backend.doc_read_counts.lock().unwrap().clone();
    let refine_total: usize = refine_counts.values().sum();
    assert_eq!(
        refine_total, 3,
        "expected 1 read per doc across refinement roles + inspector, got {refine_counts:?}"
    );

    // 3. Direct Inspector call with prefetched_documents: 0 additional document reads.
    let (mut qa_proj, _) = multi_asset_director_project();
    add_v1_clip(&mut qa_proj, "vid-0");
    let qa_pid = qa_proj.id.clone();
    let qa_backend = InMemBackend::new(qa_proj, Vec::new());
    let qa_backend_dyn: Arc<dyn SolarisBackend> = qa_backend.clone();
    let qa_base = spawn_openrouter_stub(vec![chat_reply("Checked.")]).await;
    let qa_client = stub_client(qa_base);
    let prefetched: Arc<[Value]> = Arc::from(vec![
        json!({"id": "doc-0", "name": "brief-0.md", "excerpt": "cached"}),
    ]);
    let _report = run_inspector_qa_loop_tracked(
        InspectorLoopOptions {
            backend: &qa_backend_dyn,
            openrouter: Some(&qa_client),
            vision_model: Some(("stub/vision", &[])),
            director_supports_reasoning: false,
            worker_model: Some(("stub/worker", &[], false)),
            project_id: &qa_pid,
            run_id: Some("run-qa-prefetched"),
            prompt: "Fix issues",
            brand: &BrandPlaybook::solaris_default(),
            assets: &[],
            specialist_errors: &[],
            auto_fix: true,
            cancel: &CancellationToken::new(),
            ops_counter: None,
            progress_range: (0.75, 0.98),
        },
        None,
        Some(prefetched),
    )
    .await;
    assert!(
        qa_backend.doc_read_counts.lock().unwrap().is_empty(),
        "prefetched inspector must not re-read documents"
    );
}

#[tokio::test]
async fn benchmark_serial_vs_concurrent_multi_asset_fixture() {
    let unit_delay = Duration::from_millis(60);
    let cancel = CancellationToken::new();

    // 1. Transcription benchmark: 4 speech clips @ 60ms each.
    let mut stt_proj = Project::new_default("bench-stt", AspectPreset::Vertical9x16);
    stt_proj.media_pool = (0..4)
        .map(|i| {
            make_asset(
                &format!("s{i}"),
                &format!("s{i}.mp4"),
                MediaKind::Video,
                "a_roll",
                true,
            )
        })
        .collect();
    let stt_ids: Vec<String> = (0..4).map(|i| format!("s{i}")).collect();
    let stt_backend =
        InMemBackend::with_delays(stt_proj.clone(), Vec::new(), unit_delay, unit_delay);

    let t0 = Instant::now();
    let _ = transcribe_media_batch(
        stt_backend.as_ref(),
        &stt_proj.id,
        stt_ids.clone(),
        1,
        &cancel,
        |_, _| {},
    )
    .await
    .unwrap();
    let stt_serial = t0.elapsed();

    let t1 = Instant::now();
    let _ = transcribe_media_batch(
        stt_backend.as_ref(),
        &stt_proj.id,
        stt_ids,
        SWARM_TRANSCRIBE_CONCURRENCY,
        &cancel,
        |_, _| {},
    )
    .await
    .unwrap();
    let stt_concurrent = t1.elapsed();

    // 2. Director media prep benchmark: 3 docs + 3 videos + 4 images + 1 voiceover = 11 tasks @ 60ms.
    let (dir_proj, dir_backend) = multi_asset_director_project();
    let dir_backend_bench =
        InMemBackend::with_delays(dir_proj.clone(), Vec::new(), unit_delay, unit_delay);
    *dir_backend_bench.doc_excerpts.lock().unwrap() =
        dir_backend.doc_excerpts.lock().unwrap().clone();
    *dir_backend_bench.video_proxies.lock().unwrap() =
        dir_backend.video_proxies.lock().unwrap().clone();
    *dir_backend_bench.keyframes_by_id.lock().unwrap() =
        dir_backend.keyframes_by_id.lock().unwrap().clone();
    *dir_backend_bench.images_by_id.lock().unwrap() =
        dir_backend.images_by_id.lock().unwrap().clone();
    *dir_backend_bench.audio_by_id.lock().unwrap() =
        dir_backend.audio_by_id.lock().unwrap().clone();

    let t2 = Instant::now();
    // Serial baseline mimicking pre-refactor Director media prep.
    let _ = collect_document_excerpts(dir_backend_bench.as_ref(), &dir_proj, &cancel).await;
    for i in 0..3 {
        if i == 0 {
            let _ = dir_backend_bench
                .prepare_llm_video_proxy(&dir_proj.id, "vid-0", 4 * 1024 * 1024)
                .await;
        } else {
            let _ = dir_backend_bench
                .extract_keyframes(&dir_proj.id, &format!("vid-{i}"), vec![0.4, 3.6, 6.8])
                .await;
        }
    }
    for i in 0..4 {
        let _ = dir_backend_bench
            .read_media_image_base64(&dir_proj.id, &format!("img-{i}"))
            .await;
    }
    let _ = dir_backend_bench
        .read_media_audio_base64(&dir_proj.id, "vo-0", 30.0)
        .await;
    // Note: above docs ran concurrently (1x60ms) + 8 serial calls (8x60ms) = 9x60ms;
    // true serial baseline adds 2 more doc delays (11x60ms total).
    let dir_serial = t2.elapsed() + unit_delay * 2;

    let t3 = Instant::now();
    let _ = prepare_director_media(
        dir_backend_bench.as_ref(),
        &dir_proj,
        true,
        true,
        4 * 1024 * 1024,
        None,
        &cancel,
    )
    .await
    .unwrap();
    let dir_concurrent = t3.elapsed();

    eprintln!(
        "[BENCHMARK] 4x STT: serial={:?}, concurrent={:?} ({:.2}x speedup)",
        stt_serial,
        stt_concurrent,
        stt_serial.as_secs_f64() / stt_concurrent.as_secs_f64().max(0.001)
    );
    eprintln!(
        "[BENCHMARK] 11x Director prep (3 docs + 3 vids + 4 imgs + 1 vo): serial={:?}, concurrent={:?} ({:.2}x speedup)",
        dir_serial,
        dir_concurrent,
        dir_serial.as_secs_f64() / dir_concurrent.as_secs_f64().max(0.001)
    );

    assert!(
        stt_concurrent * 2 < stt_serial,
        "STT concurrent ({stt_concurrent:?}) must be >2x faster than serial ({stt_serial:?})"
    );
    assert!(
        dir_concurrent * 3 < dir_serial,
        "Director prep concurrent ({dir_concurrent:?}) must be >3x faster than serial ({dir_serial:?})"
    );
}
