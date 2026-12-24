use serde_json::{Value, json};
use solaris_core_ir::{AgentRole, MediaAsset};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TranscriptFormat {
    None,
    TimedWords(usize),
    PlainPreview(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MediaSummaryOptions {
    pub max_assets: Option<usize>,
    pub transcript: TranscriptFormat,
    pub include_visual_metadata: bool,
    pub include_has_audio: bool,
    pub include_codec_metadata: bool,
    pub include_default_reframe: bool,
    pub include_silences: bool,
    pub max_silences: Option<usize>,
    pub include_silence_count: bool,
    pub max_beats: Option<usize>,
    pub include_beat_count: bool,
    pub max_scene_cuts: Option<usize>,
    pub include_integrated_lufs: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaSummaryPreset {
    Director,
    Worker,
    WorkerRazor,
    WorkerBRoll,
    WorkerGrade,
    WorkerCaps,
    WorkerGfx,
    WorkerMix,
    Refine,
    Planner,
}

impl MediaSummaryPreset {
    pub(crate) const fn for_worker_role(role: AgentRole) -> Self {
        match role {
            AgentRole::Razor => Self::WorkerRazor,
            AgentRole::BRoll => Self::WorkerBRoll,
            AgentRole::Grade => Self::WorkerGrade,
            AgentRole::Caps => Self::WorkerCaps,
            AgentRole::Gfx => Self::WorkerGfx,
            AgentRole::Mix => Self::WorkerMix,
            _ => Self::Worker,
        }
    }

    pub(crate) const fn options(self) -> MediaSummaryOptions {
        const BASE: MediaSummaryOptions = MediaSummaryOptions {
            max_assets: None,
            transcript: TranscriptFormat::TimedWords(250),
            include_visual_metadata: true,
            include_has_audio: true,
            include_codec_metadata: true,
            include_default_reframe: true,
            include_silences: true,
            max_silences: None,
            include_silence_count: false,
            max_beats: None,
            include_beat_count: false,
            max_scene_cuts: None,
            include_integrated_lufs: false,
        };
        match self {
            Self::Director => MediaSummaryOptions {
                transcript: TranscriptFormat::TimedWords(400),
                max_beats: Some(64),
                max_scene_cuts: Some(48),
                include_integrated_lufs: true,
                ..BASE
            },
            Self::Worker => MediaSummaryOptions {
                max_beats: Some(48),
                max_scene_cuts: Some(32),
                include_integrated_lufs: true,
                ..BASE
            },
            Self::WorkerRazor => MediaSummaryOptions {
                include_codec_metadata: false,
                max_silences: Some(32),
                include_silence_count: true,
                max_beats: Some(48),
                max_scene_cuts: Some(32),
                ..BASE
            },
            Self::WorkerBRoll => MediaSummaryOptions {
                transcript: TranscriptFormat::PlainPreview(60),
                include_codec_metadata: false,
                include_silences: false,
                max_beats: Some(48),
                max_scene_cuts: Some(32),
                ..BASE
            },
            Self::WorkerGrade => MediaSummaryOptions {
                transcript: TranscriptFormat::None,
                include_has_audio: false,
                include_default_reframe: false,
                include_silences: false,
                max_scene_cuts: Some(32),
                ..BASE
            },
            Self::WorkerCaps => MediaSummaryOptions {
                include_visual_metadata: false,
                include_codec_metadata: false,
                include_default_reframe: false,
                include_silences: false,
                ..BASE
            },
            Self::WorkerGfx => MediaSummaryOptions {
                transcript: TranscriptFormat::PlainPreview(60),
                include_codec_metadata: false,
                include_default_reframe: false,
                include_silences: false,
                max_beats: Some(48),
                max_scene_cuts: Some(32),
                ..BASE
            },
            Self::WorkerMix => MediaSummaryOptions {
                transcript: TranscriptFormat::None,
                include_visual_metadata: false,
                include_codec_metadata: false,
                include_default_reframe: false,
                max_silences: Some(32),
                include_silence_count: true,
                max_beats: Some(48),
                include_integrated_lufs: true,
                ..BASE
            },
            Self::Refine => MediaSummaryOptions {
                max_assets: Some(16),
                include_codec_metadata: false,
                include_default_reframe: false,
                ..BASE
            },
            Self::Planner => MediaSummaryOptions {
                max_assets: Some(24),
                transcript: TranscriptFormat::PlainPreview(40),
                include_silences: false,
                include_silence_count: true,
                include_beat_count: true,
                ..BASE
            },
        }
    }
}

pub(crate) fn summarize_media_pool(
    media_pool: &[MediaAsset],
    preset: MediaSummaryPreset,
) -> Vec<Value> {
    let opts = preset.options();
    media_pool
        .iter()
        .take(opts.max_assets.unwrap_or(media_pool.len()))
        .map(|m| summarize_media_asset(m, opts))
        .collect()
}

fn summarize_media_asset(m: &MediaAsset, opts: MediaSummaryOptions) -> Value {
    let i = &m.intelligence;
    let mut val = json!({
        "id": m.id,
        "name": m.name,
        "kind": m.kind,
        "role_hint": m.role_hint,
        "duration_sec": i.duration_sec,
    });
    let obj = val.as_object_mut().expect("json object");
    if opts.include_visual_metadata {
        obj.insert("width".into(), json!(i.width));
        obj.insert("height".into(), json!(i.height));
        obj.insert("fps".into(), json!(i.fps));
        obj.insert("is_log_footage".into(), json!(i.is_log_footage));
    }
    if opts.include_has_audio {
        obj.insert("has_audio".into(), json!(i.has_audio));
    }
    if opts.include_codec_metadata {
        obj.insert("codec".into(), json!(i.codec));
        obj.insert("color_space".into(), json!(i.color_space));
    }
    if opts.include_default_reframe {
        obj.insert("default_reframe".into(), json!(i.default_reframe));
    }
    if opts.include_silences {
        let silences = match opts.max_silences {
            Some(max) => json!(&i.silences[..i.silences.len().min(max)]),
            None => json!(i.silences),
        };
        obj.insert("silences".into(), silences);
    }
    if opts.include_silence_count {
        obj.insert("silence_count".into(), json!(i.silences.len()));
    }
    if let Some(max) = opts.max_beats {
        obj.insert(
            "beats".into(),
            json!(i.beats.iter().take(max).copied().collect::<Vec<_>>()),
        );
    }
    if opts.include_beat_count {
        obj.insert("beat_count".into(), json!(i.beats.len()));
    }
    if let Some(max) = opts.max_scene_cuts {
        obj.insert(
            "scene_cuts".into(),
            json!(i.scene_cuts.iter().take(max).copied().collect::<Vec<_>>()),
        );
    }
    if opts.include_integrated_lufs {
        obj.insert("integrated_lufs".into(), json!(i.integrated_lufs));
    }
    match opts.transcript {
        TranscriptFormat::None => {}
        TranscriptFormat::TimedWords(max) => {
            let words: Vec<Value> = i
                .transcript
                .iter()
                .take(max)
                .map(|w| json!({ "w": w.word, "s": w.start_sec, "e": w.end_sec }))
                .collect();
            obj.insert("transcript_words".into(), json!(i.transcript.len()));
            obj.insert("transcript".into(), Value::Array(words));
        }
        TranscriptFormat::PlainPreview(max) => {
            let preview = i
                .transcript
                .iter()
                .take(max)
                .map(|w| w.word.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            obj.insert("transcript_preview".into(), json!(preview));
        }
    }
    val
}

#[cfg(test)]
mod tests {
    use super::*;
    use solaris_core_ir::{MediaIntelligenceManifest, MediaKind, TimeSpan, TranscriptWord};
    use std::collections::BTreeSet;

    fn sample_asset(idx: usize) -> MediaAsset {
        MediaAsset {
            id: format!("m{idx}"),
            name: format!("clip-{idx}.mp4"),
            path: format!("/tmp/clip-{idx}.mp4"),
            kind: MediaKind::Video,
            role_hint: "a_roll".to_string(),
            added_at: chrono::Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                width: Some(1920),
                height: Some(1080),
                fps: Some(30.0),
                codec: Some("h264".to_string()),
                color_space: Some("bt709".to_string()),
                default_reframe: None,
                duration_sec: 42.5,
                has_audio: true,
                is_log_footage: false,
                integrated_lufs: Some(-16.0),
                silences: vec![
                    TimeSpan {
                        start_sec: 1.0,
                        end_sec: 1.8,
                    },
                    TimeSpan {
                        start_sec: 5.0,
                        end_sec: 5.4,
                    },
                ],
                beats: (0..80).map(|i| i as f64 * 0.5).collect(),
                scene_cuts: (0..60).map(|i| i as f64 * 1.25).collect(),
                transcript: (0..450)
                    .map(|i| TranscriptWord {
                        word: format!("w{i}"),
                        start_sec: i as f64 * 0.25,
                        end_sec: i as f64 * 0.25 + 0.125,
                    })
                    .collect(),
                ..Default::default()
            }),
        }
    }

    fn key_set(val: &Value) -> BTreeSet<String> {
        val.as_object()
            .expect("media summary entry should be an object")
            .keys()
            .cloned()
            .collect()
    }

    fn expected_keys(keys: &[&str]) -> BTreeSet<String> {
        keys.iter().map(|k| (*k).to_string()).collect()
    }

    #[test]
    fn director_preset_emits_19_keys_and_expected_caps() {
        let pool: Vec<MediaAsset> = (0..30).map(sample_asset).collect();
        let summary = summarize_media_pool(&pool, MediaSummaryPreset::Director);
        assert_eq!(summary.len(), 30);

        let first = &summary[0];
        assert_eq!(
            key_set(first),
            expected_keys(&[
                "id",
                "name",
                "kind",
                "role_hint",
                "width",
                "height",
                "fps",
                "codec",
                "color_space",
                "default_reframe",
                "duration_sec",
                "is_log_footage",
                "has_audio",
                "silences",
                "beats",
                "scene_cuts",
                "transcript_words",
                "transcript",
                "integrated_lufs",
            ])
        );
        assert_eq!(first["beats"].as_array().unwrap().len(), 64);
        assert_eq!(first["scene_cuts"].as_array().unwrap().len(), 48);
        assert_eq!(first["transcript_words"], 450);
        assert_eq!(first["transcript"].as_array().unwrap().len(), 400);
        assert_eq!(
            first["transcript"][0],
            json!({ "w": "w0", "s": 0.0, "e": 0.125 })
        );
        assert_eq!(first["silences"].as_array().unwrap().len(), 2);
        assert_eq!(first["integrated_lufs"], -16.0);
    }

    #[test]
    fn worker_preset_emits_19_keys_and_tighter_caps() {
        let pool: Vec<MediaAsset> = (0..30).map(sample_asset).collect();
        let summary = summarize_media_pool(&pool, MediaSummaryPreset::Worker);
        assert_eq!(summary.len(), 30);

        let first = &summary[0];
        assert_eq!(
            key_set(first),
            expected_keys(&[
                "id",
                "name",
                "kind",
                "role_hint",
                "width",
                "height",
                "fps",
                "codec",
                "color_space",
                "default_reframe",
                "duration_sec",
                "is_log_footage",
                "has_audio",
                "silences",
                "beats",
                "scene_cuts",
                "integrated_lufs",
                "transcript_words",
                "transcript",
            ])
        );
        assert_eq!(first["beats"].as_array().unwrap().len(), 48);
        assert_eq!(first["scene_cuts"].as_array().unwrap().len(), 32);
        assert_eq!(first["transcript_words"], 450);
        assert_eq!(first["transcript"].as_array().unwrap().len(), 250);
        assert_eq!(first["silences"].as_array().unwrap().len(), 2);
        assert_eq!(first["integrated_lufs"], -16.0);
    }

    #[test]
    fn refine_preset_caps_assets_at_16_and_emits_13_keys() {
        let pool: Vec<MediaAsset> = (0..30).map(sample_asset).collect();
        let summary = summarize_media_pool(&pool, MediaSummaryPreset::Refine);
        assert_eq!(summary.len(), 16);

        let first = &summary[0];
        assert_eq!(
            key_set(first),
            expected_keys(&[
                "id",
                "name",
                "kind",
                "role_hint",
                "width",
                "height",
                "fps",
                "duration_sec",
                "has_audio",
                "is_log_footage",
                "silences",
                "transcript_words",
                "transcript",
            ])
        );
        assert_eq!(first["transcript_words"], 450);
        assert_eq!(first["transcript"].as_array().unwrap().len(), 250);
        assert_eq!(first["silences"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn planner_preset_caps_assets_at_24_and_emits_16_keys() {
        let pool: Vec<MediaAsset> = (0..30).map(sample_asset).collect();
        let summary = summarize_media_pool(&pool, MediaSummaryPreset::Planner);
        assert_eq!(summary.len(), 24);

        let first = &summary[0];
        assert_eq!(
            key_set(first),
            expected_keys(&[
                "id",
                "name",
                "kind",
                "role_hint",
                "width",
                "height",
                "fps",
                "codec",
                "color_space",
                "default_reframe",
                "duration_sec",
                "has_audio",
                "is_log_footage",
                "silence_count",
                "beat_count",
                "transcript_preview",
            ])
        );
        assert_eq!(first["silence_count"], 2);
        assert_eq!(first["beat_count"], 80);
        let preview = first["transcript_preview"]
            .as_str()
            .expect("transcript_preview should be a string");
        let words: Vec<&str> = preview.split_whitespace().collect();
        assert_eq!(words.len(), 40);
        assert_eq!(words[0], "w0");
        assert_eq!(words[39], "w39");
    }

    fn sample_asset_with_many_silences(idx: usize) -> MediaAsset {
        let mut asset = sample_asset(idx);
        std::sync::Arc::make_mut(&mut asset.intelligence).silences = (0..80)
            .map(|i| TimeSpan {
                start_sec: i as f64 * 2.0,
                end_sec: i as f64 * 2.0 + 0.4,
            })
            .collect();
        asset
    }

    #[test]
    fn role_scoped_worker_presets_emit_expected_keys_and_bounds() {
        let pool = vec![sample_asset_with_many_silences(0)];

        // Razor: bounded silences + silence_count, scene_cuts, beats, timed transcript words
        let razor =
            &summarize_media_pool(&pool, MediaSummaryPreset::for_worker_role(AgentRole::Razor))[0];
        assert_eq!(
            key_set(razor),
            expected_keys(&[
                "id",
                "name",
                "kind",
                "role_hint",
                "duration_sec",
                "width",
                "height",
                "fps",
                "is_log_footage",
                "has_audio",
                "default_reframe",
                "silences",
                "silence_count",
                "beats",
                "scene_cuts",
                "transcript_words",
                "transcript",
            ])
        );
        assert_eq!(razor["silences"].as_array().unwrap().len(), 32);
        assert_eq!(razor["silence_count"], 80);
        assert_eq!(razor["beats"].as_array().unwrap().len(), 48);
        assert_eq!(razor["scene_cuts"].as_array().unwrap().len(), 32);
        assert_eq!(razor["transcript_words"], 450);
        assert_eq!(razor["transcript"].as_array().unwrap().len(), 250);

        // BRoll: scene_cuts, beats, PlainPreview transcript without timed words or silences
        let broll =
            &summarize_media_pool(&pool, MediaSummaryPreset::for_worker_role(AgentRole::BRoll))[0];
        assert_eq!(
            key_set(broll),
            expected_keys(&[
                "id",
                "name",
                "kind",
                "role_hint",
                "duration_sec",
                "width",
                "height",
                "fps",
                "is_log_footage",
                "has_audio",
                "default_reframe",
                "beats",
                "scene_cuts",
                "transcript_preview",
            ])
        );
        assert_eq!(broll["beats"].as_array().unwrap().len(), 48);
        assert_eq!(broll["scene_cuts"].as_array().unwrap().len(), 32);
        assert_eq!(
            broll["transcript_preview"]
                .as_str()
                .unwrap()
                .split_whitespace()
                .count(),
            60
        );

        // Caps: timed transcript words, has_audio, duration_sec without silences, beats, scene_cuts, lufs, or codec
        let caps =
            &summarize_media_pool(&pool, MediaSummaryPreset::for_worker_role(AgentRole::Caps))[0];
        assert_eq!(
            key_set(caps),
            expected_keys(&[
                "id",
                "name",
                "kind",
                "role_hint",
                "duration_sec",
                "has_audio",
                "transcript_words",
                "transcript",
            ])
        );
        assert_eq!(caps["transcript_words"], 450);
        assert_eq!(caps["transcript"].as_array().unwrap().len(), 250);

        // Gfx: scene_cuts, beats, PlainPreview transcript without timed words, silences, or lufs
        let gfx =
            &summarize_media_pool(&pool, MediaSummaryPreset::for_worker_role(AgentRole::Gfx))[0];
        assert_eq!(
            key_set(gfx),
            expected_keys(&[
                "id",
                "name",
                "kind",
                "role_hint",
                "duration_sec",
                "width",
                "height",
                "fps",
                "is_log_footage",
                "has_audio",
                "beats",
                "scene_cuts",
                "transcript_preview",
            ])
        );
        assert_eq!(gfx["beats"].as_array().unwrap().len(), 48);
        assert_eq!(gfx["scene_cuts"].as_array().unwrap().len(), 32);
        assert_eq!(
            gfx["transcript_preview"]
                .as_str()
                .unwrap()
                .split_whitespace()
                .count(),
            60
        );

        // Grade: visual + color fields + scene_cuts without transcript, silences, beats, or lufs
        let grade =
            &summarize_media_pool(&pool, MediaSummaryPreset::for_worker_role(AgentRole::Grade))[0];
        assert_eq!(
            key_set(grade),
            expected_keys(&[
                "id",
                "name",
                "kind",
                "role_hint",
                "duration_sec",
                "width",
                "height",
                "fps",
                "is_log_footage",
                "codec",
                "color_space",
                "scene_cuts",
            ])
        );
        assert_eq!(grade["scene_cuts"].as_array().unwrap().len(), 32);

        // Mix: audio fields + beats + bounded silences + silence_count without transcript, scene_cuts, codec, color_space, default_reframe
        let mix =
            &summarize_media_pool(&pool, MediaSummaryPreset::for_worker_role(AgentRole::Mix))[0];
        assert_eq!(
            key_set(mix),
            expected_keys(&[
                "id",
                "name",
                "kind",
                "role_hint",
                "duration_sec",
                "has_audio",
                "silences",
                "silence_count",
                "beats",
                "integrated_lufs",
            ])
        );
        assert_eq!(mix["silences"].as_array().unwrap().len(), 32);
        assert_eq!(mix["silence_count"], 80);
        assert_eq!(mix["beats"].as_array().unwrap().len(), 48);
        assert_eq!(mix["integrated_lufs"], -16.0);
    }
}
