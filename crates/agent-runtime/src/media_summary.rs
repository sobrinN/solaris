use serde_json::{Value, json};
use solaris_core_ir::MediaAsset;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TranscriptFormat {
    TimedWords(usize),
    PlainPreview(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MediaSummaryOptions {
    pub max_assets: Option<usize>,
    pub transcript: TranscriptFormat,
    pub include_codec_metadata: bool,
    pub include_silences: bool,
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
    Refine,
    Planner,
}

impl MediaSummaryPreset {
    pub(crate) const fn options(self) -> MediaSummaryOptions {
        const BASE: MediaSummaryOptions = MediaSummaryOptions {
            max_assets: None,
            transcript: TranscriptFormat::TimedWords(250),
            include_codec_metadata: true,
            include_silences: true,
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
            Self::Refine => MediaSummaryOptions {
                max_assets: Some(16),
                include_codec_metadata: false,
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
        "id": m.id, "name": m.name, "kind": m.kind, "role_hint": m.role_hint,
        "width": i.width, "height": i.height, "fps": i.fps,
        "duration_sec": i.duration_sec, "has_audio": i.has_audio, "is_log_footage": i.is_log_footage,
    });
    let obj = val.as_object_mut().expect("json object");
    if opts.include_codec_metadata {
        obj.insert("codec".into(), json!(i.codec));
        obj.insert("color_space".into(), json!(i.color_space));
        obj.insert("default_reframe".into(), json!(i.default_reframe));
    }
    if opts.include_silences {
        obj.insert("silences".into(), json!(i.silences));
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
}
