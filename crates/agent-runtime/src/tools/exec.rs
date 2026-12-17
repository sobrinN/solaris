use std::collections::HashSet;

use base64::Engine;
use serde_json::{Value, json};
use solaris_core_ir::{
    AgentRole, AspectPreset, AudioSettings, BrandPlaybook, CaptionBlock, CaptionPreset,
    CaptionWord, Clip, ClipKind, ColorGrade, CommandMeta, ExportFormat, ExportQuality,
    ExportRequest, GfxInstance, MediaAsset, MediaKind, MotionAssertion, Project, RgbTriplet,
    SavedCodeAsset, TimelineCommand, Track, TrackKind, TranscriptWord, Transform2D,
    validate_single_asset,
};

use crate::backend::SolarisBackend;
use crate::error::AgentError;
use crate::lint::lint_gfx_html;
use crate::swarm::run_qa_pass;
use crate::tools::schemas::{ToolOutput, normalize_tool_name};

fn deep_merge_json(base: &Value, patch: &Value) -> Value {
    match (base, patch) {
        (Value::Object(b), Value::Object(p)) => {
            let mut merged = b.clone();
            for (k, v) in p {
                let next = match merged.get(k) {
                    Some(existing) => deep_merge_json(existing, v),
                    None => v.clone(),
                };
                merged.insert(k.clone(), next);
            }
            Value::Object(merged)
        }
        (_, other) => other.clone(),
    }
}

pub(crate) fn push_restore_clip_metadata(
    commands: &mut Vec<TimelineCommand>,
    track_id: &str,
    clip_id: &str,
    existing: &Clip,
) {
    if let Some(transition_in) = existing.transition_in.clone() {
        commands.push(TimelineCommand::SetClipTransition {
            track_id: track_id.to_string(),
            clip_id: clip_id.to_string(),
            transition_in: Some(transition_in),
        });
    }
    if existing.playback_rate.is_some() || existing.speed_ramp.is_some() {
        commands.push(TimelineCommand::SetClipSpeed {
            track_id: track_id.to_string(),
            clip_id: clip_id.to_string(),
            playback_rate: existing.playback_rate,
            speed_ramp: existing.speed_ramp,
        });
    }
    if existing.audio != AudioSettings::default() {
        commands.push(TimelineCommand::SetAudioSettings {
            track_id: track_id.to_string(),
            clip_id: clip_id.to_string(),
            audio: existing.audio.clone(),
        });
    }
}

fn parse_optional_enum<T: serde::de::DeserializeOwned>(
    args: &Value,
    key: &str,
) -> Result<Option<T>, AgentError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => serde_json::from_value::<T>(v.clone())
            .map(Some)
            .map_err(|e| AgentError::ToolError(format!("invalid argument '{key}': {e}"))),
    }
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, AgentError> {
    args.get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| AgentError::ToolError(format!("missing required string argument '{key}'")))
}

fn optional_non_empty_str<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, AgentError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            Ok((!trimmed.is_empty()).then_some(trimmed))
        }
        Some(_) => Err(AgentError::ToolError(format!(
            "invalid argument '{key}': expected string"
        ))),
    }
}

fn resolve_text_track<'a>(proj: &'a Project, track_id: &str) -> Result<&'a Track, AgentError> {
    let track = proj
        .tracks
        .iter()
        .find(|t| t.id == track_id)
        .ok_or_else(|| AgentError::ToolError(format!("track '{track_id}' not found")))?;
    if track.kind != TrackKind::Text {
        return Err(AgentError::ToolError(format!(
            "track '{}' ({:?}) is not a Text track (expected t1 or t2)",
            track.id, track.kind
        )));
    }
    Ok(track)
}

fn resolve_overlay_track<'a>(proj: &'a Project, track_id: &str) -> Result<&'a Track, AgentError> {
    let track = proj
        .tracks
        .iter()
        .find(|t| t.id == track_id)
        .ok_or_else(|| AgentError::ToolError(format!("track '{track_id}' not found")))?;
    if !matches!(track.kind, TrackKind::Gfx | TrackKind::Text) {
        return Err(AgentError::ToolError(format!(
            "track '{}' ({:?}) does not support GFX overlays (expected g1, t2, or t1)",
            track.id, track.kind
        )));
    }
    Ok(track)
}

fn extract_inline_html(args: &Value) -> Option<String> {
    ["inline_html", "html_source", "html"]
        .into_iter()
        .find_map(|key| {
            args.get(key)
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
}

fn req_f64(args: &Value, key: &str) -> Result<f64, AgentError> {
    args.get(key)
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite())
        .ok_or_else(|| AgentError::ToolError(format!("missing required number argument '{key}'")))
}

fn validate_safe_id(id: &str) -> Result<(), AgentError> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(AgentError::ToolError(format!(
            "invalid identifier '{id}': expected 1..=64 ASCII [a-zA-Z0-9_-]"
        )));
    }
    Ok(())
}

/// Rewrites caption text while keeping it in sync with narration: when the word
/// count is unchanged the original transcript timings are preserved 1:1; otherwise
/// words are redistributed across the original spoken span.
pub(crate) fn retime_caption_words(
    original: &[CaptionWord],
    text: &str,
    clip: &Clip,
) -> Vec<CaptionWord> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    if tokens.len() == original.len() {
        return original
            .iter()
            .zip(tokens)
            .map(|(w, t)| CaptionWord {
                text: t.to_string(),
                start_sec: w.start_sec,
                end_sec: w.end_sec,
            })
            .collect();
    }
    let span_start = original
        .first()
        .map(|w| w.start_sec)
        .unwrap_or(clip.start_sec);
    let span_end = original
        .last()
        .map(|w| w.end_sec)
        .unwrap_or(clip.start_sec + clip.duration_sec)
        .max(span_start + 0.05);
    let step = (span_end - span_start) / tokens.len().max(1) as f64;
    tokens
        .iter()
        .enumerate()
        .map(|(i, t)| CaptionWord {
            text: (*t).to_string(),
            start_sec: span_start + step * i as f64,
            end_sec: span_start + step * (i + 1) as f64,
        })
        .collect()
}

fn parse_smart_reframe(val: Option<&Value>) -> Option<solaris_core_ir::SmartReframeBox> {
    let obj = val?.as_object()?;
    let x = obj.get("x")?.as_f64()?.clamp(0.0, 0.95);
    let y = obj.get("y")?.as_f64()?.clamp(0.0, 0.95);
    let w = obj.get("width")?.as_f64()?.clamp(0.05, 1.0 - x);
    let h = obj.get("height")?.as_f64()?.clamp(0.05, 1.0 - y);
    if !(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite()) {
        return None;
    }
    Some(solaris_core_ir::SmartReframeBox {
        x,
        y,
        width: w,
        height: h,
    })
}

fn apply_rgb_patch(target: &mut RgbTriplet, obj: Option<&Value>) {
    let Some(v) = obj.and_then(|v| v.as_object()) else {
        return;
    };
    if let Some(r) = v
        .get("r")
        .and_then(|n| n.as_f64())
        .filter(|n| n.is_finite())
    {
        target.r = r;
    }
    if let Some(g) = v
        .get("g")
        .and_then(|n| n.as_f64())
        .filter(|n| n.is_finite())
    {
        target.g = g;
    }
    if let Some(b) = v
        .get("b")
        .and_then(|n| n.as_f64())
        .filter(|n| n.is_finite())
    {
        target.b = b;
    }
}

fn apply_color_grade_patch(grade: &mut ColorGrade, args: &Value, trim_lut_path: bool) {
    apply_rgb_patch(&mut grade.lift, args.get("lift"));
    apply_rgb_patch(&mut grade.gamma, args.get("gamma"));
    apply_rgb_patch(&mut grade.gain, args.get("gain"));

    if let Some(v) = args.get("contrast").and_then(|v| v.as_f64()) {
        grade.contrast = v;
    }
    if let Some(v) = args.get("saturation").and_then(|v| v.as_f64()) {
        grade.saturation = v;
    }
    if let Some(v) = args.get("exposure").and_then(|v| v.as_f64()) {
        grade.exposure = v;
    }
    if let Some(v) = args.get("brightness").and_then(|v| v.as_f64()) {
        grade.brightness = v;
    }
    if let Some(v) = args.get("temp").and_then(|v| v.as_f64()) {
        grade.temp = v;
    }
    if let Some(v) = args.get("tint").and_then(|v| v.as_f64()) {
        grade.tint = v;
    }
    if let Some(lut_val) = args.get("lut_path") {
        if lut_val.is_null() {
            grade.lut_path = None;
        } else if let Some(s) = lut_val.as_str() {
            let trimmed = s.trim();
            grade.lut_path = (!trimmed.is_empty()).then(|| {
                if trim_lut_path {
                    trimmed.to_string()
                } else {
                    s.to_string()
                }
            });
        }
    }
    if let Some(v) = args.get("lut_intensity").and_then(|v| v.as_f64()) {
        grade.lut_intensity = v;
    }
    if let Some(v) = args.get("vignette").and_then(|v| v.as_f64()) {
        grade.vignette = v;
    }
    if let Some(v) = args.get("grain").and_then(|v| v.as_f64()) {
        grade.grain = v;
    }
    if let Some(preset_val) = args.get("look_preset") {
        if preset_val.is_null() {
            grade.look_preset = None;
        } else if let Some(s) = preset_val.as_str() {
            grade.look_preset = (!s.trim().is_empty()).then(|| s.trim().to_string());
        }
    }
}

fn map_transcript_to_timeline(
    words: &[TranscriptWord],
    media_id: &str,
    speech_clips: &[&Clip],
) -> Vec<TranscriptWord> {
    let mut matching: Vec<&Clip> = speech_clips
        .iter()
        .copied()
        .filter(|c| matches!(&c.payload, ClipKind::Media { media_id: mid, .. } if mid == media_id))
        .collect();
    matching.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));

    if matching.is_empty() {
        return words.to_vec();
    }

    let mut mapped = Vec::new();
    let last_clip_idx = matching.len() - 1;
    for (idx, clip) in matching.iter().enumerate() {
        let rate = clip
            .playback_rate
            .filter(|r| r.is_finite() && *r > 0.0)
            .unwrap_or(1.0);
        let src_start = clip.source_in_sec;
        let src_end = clip.source_in_sec + clip.duration_sec * rate;
        for w in words {
            // Assign split-boundary words strictly by midpoint so no word is duplicated across adjacent split clips.
            let mid = 0.5 * (w.start_sec + w.end_sec);
            let in_clip = if idx == last_clip_idx {
                mid >= src_start && mid <= src_end
            } else {
                mid >= src_start && mid < src_end
            };
            if in_clip {
                let clamped_s = w.start_sec.max(src_start);
                let clamped_e = w.end_sec.min(src_end);
                if clamped_e > clamped_s {
                    mapped.push(TranscriptWord {
                        word: w.word.clone(),
                        start_sec: clip.start_sec + (clamped_s - src_start) / rate,
                        end_sec: clip.start_sec + (clamped_e - src_start) / rate,
                    });
                }
            }
        }
    }
    mapped.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
    mapped
}

fn strip_waveform_peaks(asset_val: &mut Value) {
    if let Some(intel) = asset_val
        .get_mut("intelligence")
        .and_then(Value::as_object_mut)
    {
        let count = intel
            .remove("waveform_peaks")
            .and_then(|v| v.as_array().map(Vec::len))
            .unwrap_or(0);
        intel.insert("waveform_peaks_count".to_string(), json!(count));
    }
}

fn compact_media_asset_json(asset: &MediaAsset) -> Value {
    let mut val = serde_json::to_value(asset).unwrap_or_default();
    strip_waveform_peaks(&mut val);
    val
}

fn compact_project_json(proj: &Project) -> Value {
    let mut val = serde_json::to_value(proj).unwrap_or_default();
    if let Some(pool) = val.get_mut("media_pool").and_then(Value::as_array_mut) {
        for item in pool {
            strip_waveform_peaks(item);
        }
    }
    if let Some(log) = val.get_mut("activity_log").and_then(Value::as_array_mut)
        && log.len() > 20
    {
        let keep_from = log.len() - 20;
        log.drain(..keep_from);
    }
    val
}

fn is_cjk_char(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0xAC00..=0xD7AF
    )
}

fn is_closing_quote_or_bracket(c: char) -> bool {
    matches!(
        c,
        '"' | '\'' | '”' | '’' | ')' | ']' | '」' | '』' | '》' | '）' | '»'
    )
}

fn is_clause_punctuation(c: char) -> bool {
    matches!(
        c,
        '.' | '!'
            | '?'
            | ':'
            | ';'
            | ','
            | '…'
            | '—'
            | '–'
            | '。'
            | '！'
            | '？'
            | '，'
            | '、'
            | '；'
            | '：'
            | '،'
            | '؛'
            | '؟'
    )
}

fn ends_with_clause_punctuation(word: &str) -> bool {
    let trimmed = word.trim_end_matches(is_closing_quote_or_bracket);
    let Some(last) = trimmed.chars().next_back() else {
        return false;
    };
    if !is_clause_punctuation(last) {
        return false;
    }
    if last == '.' {
        let lower = trimmed
            .trim_start_matches(['"', '\'', '“', '‘', '(', '['])
            .to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "dr." | "mr." | "ms." | "mrs." | "vs." | "e.g." | "i.e." | "etc."
        ) {
            return false;
        }
        let bytes = lower.as_bytes();
        if bytes.len() == 2 && bytes[0].is_ascii_digit() && bytes[1] == b'.' {
            return false;
        }
    }
    true
}

fn split_long_cjk_token(token: &str) -> Vec<String> {
    let chars: Vec<char> = token.chars().collect();
    if chars.len() <= 6 || !chars.iter().any(|&c| is_cjk_char(c)) {
        return vec![token.to_string()];
    }

    // First break at embedded clause punctuation (keeping trailing closing quotes/brackets attached).
    let mut clauses: Vec<Vec<char>> = Vec::new();
    let mut cur: Vec<char> = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        cur.push(ch);
        i += 1;
        if is_clause_punctuation(ch) {
            while i < chars.len() && is_closing_quote_or_bracket(chars[i]) {
                cur.push(chars[i]);
                i += 1;
            }
            clauses.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        clauses.push(cur);
    }

    // Balance any remaining >6-char clause into <=4-char chunks so captions fit safe zones cleanly.
    let mut out: Vec<String> = Vec::new();
    for clause in clauses {
        if clause.len() <= 6 {
            out.push(clause.into_iter().collect());
            continue;
        }
        let num_chunks = clause.len().div_ceil(4);
        let base = clause.len() / num_chunks;
        let rem = clause.len() % num_chunks;
        let mut pos = 0usize;
        for chunk_idx in 0..num_chunks {
            let size = base + usize::from(chunk_idx < rem);
            out.push(clause[pos..pos + size].iter().collect());
            pos += size;
        }
    }
    out
}

fn tokenize_caption_text(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for raw in text.split_whitespace() {
        tokens.extend(split_long_cjk_token(raw));
    }
    tokens
}

fn resolve_caption_style_defaults(
    args: &Value,
    preset: CaptionPreset,
    brand: Option<&BrandPlaybook>,
) -> Result<(String, String), AgentError> {
    let explicit_font = optional_non_empty_str(args, "font_family")?;
    let explicit_highlight = optional_non_empty_str(args, "highlight_color")?;
    let brand_font = brand
        .map(|b| b.tokens.font_display.trim())
        .filter(|s| !s.is_empty());
    let font_family = if let Some(f) = explicit_font {
        f.to_string()
    } else if preset == CaptionPreset::EditorialSerif {
        match brand_font {
            Some(f) if !f.eq_ignore_ascii_case("sora") => f.to_string(),
            _ => "Instrument Serif".to_string(),
        }
    } else {
        brand_font.unwrap_or("Sora").to_string()
    };

    let brand_highlight = brand
        .map(|b| b.tokens.accent_secondary.trim())
        .filter(|s| !s.is_empty());
    let highlight_color = if let Some(c) = explicit_highlight {
        c.to_string()
    } else if preset == CaptionPreset::EditorialSerif {
        let locked = brand.is_some_and(|b| b.lock_brand_palette);
        match brand_highlight {
            Some(c) if locked || !c.eq_ignore_ascii_case("#F7B733") => c.to_string(),
            _ => "#E8C57B".to_string(),
        }
    } else {
        brand_highlight.unwrap_or("#F7B733").to_string()
    };
    Ok((font_family, highlight_color))
}

fn apply_caption_style_patch(
    next: &mut CaptionBlock,
    preset: Option<CaptionPreset>,
    font_family: Option<&str>,
    highlight_color: Option<&str>,
) {
    if let Some(p) = preset {
        next.preset = p;
    }
    if let Some(f) = font_family {
        next.font_family = f.to_string();
    } else if preset == Some(CaptionPreset::EditorialSerif) {
        let trimmed = next.font_family.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("sora") {
            next.font_family = "Instrument Serif".to_string();
        }
    }
    if let Some(c) = highlight_color {
        next.highlight_color = c.to_string();
    }
}

fn build_caption_clips_from_bursts(
    mut bursts: Vec<Vec<&TranscriptWord>>,
    id_prefix: &str,
    cap_y: f64,
    preset: CaptionPreset,
    font_family: &str,
    highlight_color: &str,
) -> Vec<Clip> {
    bursts.retain(|b| !b.is_empty());
    bursts.sort_by(|a, b| a[0].start_sec.total_cmp(&b[0].start_sec));

    let mut clips = Vec::with_capacity(bursts.len());
    for (idx, chunk) in bursts.iter().enumerate() {
        let Some(first) = chunk.first() else { continue };
        let Some(last) = chunk.last() else { continue };
        let start_sec = first.start_sec.max(0.0);
        let mut duration_sec = (last.end_sec - start_sec).max(0.25);
        if let Some(next_start) = bursts
            .get(idx + 1)
            .and_then(|next| next.first())
            .map(|w| w.start_sec)
        {
            let avail = (next_start - start_sec).max(0.01);
            let max_no_overlap = if avail > 0.07 {
                avail - 0.02
            } else if avail > 0.02 {
                (avail - 0.01).max(0.01)
            } else {
                avail
            };
            duration_sec = duration_sec.min(max_no_overlap);
        }
        let clip_end = start_sec + duration_sec;
        let label = chunk
            .iter()
            .map(|w| w.word.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let words = chunk
            .iter()
            .map(|w| {
                let ws = w.start_sec.clamp(start_sec, clip_end);
                let we = w.end_sec.clamp(ws, clip_end);
                CaptionWord {
                    text: w.word.clone(),
                    start_sec: ws,
                    end_sec: we,
                }
            })
            .collect();
        clips.push(Clip {
            id: format!("{id_prefix}-{idx}-{}", uuid::Uuid::new_v4().simple()),
            label,
            start_sec,
            duration_sec,
            source_in_sec: 0.0,
            transform: Transform2D {
                y: cap_y,
                ..Transform2D::default()
            },
            audio: AudioSettings::default(),
            payload: ClipKind::Caption {
                caption: CaptionBlock {
                    words,
                    preset,
                    font_family: font_family.to_string(),
                    highlight_color: highlight_color.to_string(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });
    }
    clips
}

fn split_caption_bursts(
    words: &[TranscriptWord],
    words_per_burst: usize,
    silence_gap_sec: f64,
) -> Vec<Vec<&TranscriptWord>> {
    let max_w = words_per_burst.max(1);
    // First group into natural phrases separated by silence gaps or clause/sentence punctuation.
    let mut phrases: Vec<Vec<&TranscriptWord>> = Vec::new();
    let mut current: Vec<&TranscriptWord> = Vec::new();
    for w in words {
        let gap_exceeded = current
            .last()
            .is_some_and(|prev| w.start_sec - prev.end_sec > silence_gap_sec);
        if !current.is_empty() && gap_exceeded {
            phrases.push(std::mem::take(&mut current));
        }
        current.push(w);
        if ends_with_clause_punctuation(&w.word) {
            phrases.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        phrases.push(current);
    }

    // Balance any phrase longer than `max_w` evenly (e.g., 4 words -> 2+2 instead of 3+1).
    let mut bursts: Vec<Vec<&TranscriptWord>> = Vec::new();
    for phrase in phrases {
        if phrase.len() <= max_w {
            bursts.push(phrase);
            continue;
        }
        let num_chunks = phrase.len().div_ceil(max_w);
        let base = phrase.len() / num_chunks;
        let rem = phrase.len() % num_chunks;
        let mut cursor = 0usize;
        for chunk_idx in 0..num_chunks {
            let size = base + usize::from(chunk_idx < rem);
            bursts.push(phrase[cursor..cursor + size].to_vec());
            cursor += size;
        }
    }
    bursts
}

pub async fn execute_tool(
    backend: &dyn SolarisBackend,
    raw_name: &str,
    args: Value,
    meta: CommandMeta,
) -> Result<ToolOutput, AgentError> {
    let name = normalize_tool_name(raw_name.trim());
    match name {
        "project.list" => {
            let list = backend.list_projects().await?;
            Ok(ToolOutput {
                text: format!("Found {} projects", list.len()),
                structured: json!({ "projects": list }),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "project.create" => {
            let pname = req_str(&args, "name")?.to_string();
            let aspect: Option<AspectPreset> = parse_optional_enum(&args, "aspect_preset")?;
            let brand_id = args
                .get("brand_playbook_id")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let prompt = args
                .get("prompt")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let template_id = args
                .get("template_id")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let proj = backend
                .create_project(pname, aspect, brand_id, prompt, template_id)
                .await?;
            Ok(ToolOutput {
                text: format!("Created project '{}' ({})", proj.name, proj.id),
                structured: serde_json::to_value(&proj).unwrap_or_default(),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "project.run_qa" => {
            let pid = req_str(&args, "project_id")?;
            // Fail cleanly on missing project IDs instead of returning an Ok report
            let _ = backend.get_project(pid).await?;
            let auto_fix = args
                .get("auto_fix")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let cancel = tokio_util::sync::CancellationToken::new();
            let report = run_qa_pass(backend, None, None, pid, auto_fix, &cancel, None).await;
            Ok(ToolOutput {
                text: format!(
                    "QA score {}/100 ({} passed, {} auto-fixes, {} frames inspected)",
                    report.score,
                    if report.passed {
                        "PASSED"
                    } else {
                        "NEEDS ATTENTION"
                    },
                    report.auto_fixes_applied,
                    report.frames_inspected
                ),
                structured: serde_json::to_value(&report).unwrap_or_default(),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "project.get" => {
            let pid = req_str(&args, "project_id")?;
            let proj = backend.get_project(pid).await?;
            Ok(ToolOutput {
                text: format!("Project '{}' rev {}", proj.name, proj.revision),
                structured: compact_project_json(&proj),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "project.undo" => {
            let pid = req_str(&args, "project_id")?;
            let proj = backend.undo(pid).await?;
            Ok(ToolOutput {
                text: format!("Undid last op (now rev {})", proj.revision),
                structured: json!({ "revision": proj.revision }),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "project.redo" => {
            let pid = req_str(&args, "project_id")?;
            let proj = backend.redo(pid).await?;
            Ok(ToolOutput {
                text: format!("Redid op (now rev {})", proj.revision),
                structured: json!({ "revision": proj.revision }),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "project.lock_track" => {
            let pid = req_str(&args, "project_id")?;
            let tid = req_str(&args, "track_id")?;
            backend
                .acquire_track_lock(pid, tid, &meta.agent_id, meta.role)
                .await?;
            Ok(ToolOutput {
                text: format!("Locked track {tid}"),
                structured: json!({ "locked": tid }),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "project.unlock_track" => {
            let pid = req_str(&args, "project_id")?;
            let tid = req_str(&args, "track_id")?;
            backend.release_track_lock(pid, tid, &meta.agent_id).await?;
            Ok(ToolOutput {
                text: format!("Unlocked track {tid}"),
                structured: json!({ "unlocked": tid }),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "media.import" => {
            let pid = req_str(&args, "project_id")?;
            let items = args
                .get("paths")
                .and_then(|v| v.as_array())
                .ok_or_else(|| AgentError::ToolError("missing paths array".to_string()))?;
            let mut pairs = Vec::with_capacity(items.len());
            for item in items {
                let p = item.get("path").and_then(|v| v.as_str()).ok_or_else(|| {
                    AgentError::ToolError("path entry missing string path".to_string())
                })?;
                let hint = item
                    .get("role_hint")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                pairs.push((p.to_string(), hint));
            }
            let assets = backend.import_media_paths(pid, pairs).await?;
            Ok(ToolOutput {
                text: format!("Imported {} media asset(s)", assets.len()),
                structured: json!({ "media": assets }),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "media.get_manifest" => {
            let pid = req_str(&args, "project_id")?;
            let proj = backend.get_project(pid).await?;
            if let Some(mid) = args.get("media_id").and_then(|v| v.as_str()) {
                let asset = proj
                    .media_pool
                    .into_iter()
                    .find(|m| m.id == mid)
                    .ok_or_else(|| AgentError::ToolError(format!("media '{mid}' not found")))?;
                Ok(ToolOutput {
                    text: format!("Manifest for '{}'", asset.name),
                    structured: compact_media_asset_json(&asset),
                    image_png_base64: None,
                    images_png_base64: Vec::new(),
                })
            } else {
                let compact_pool: Vec<Value> = proj
                    .media_pool
                    .iter()
                    .map(compact_media_asset_json)
                    .collect();
                Ok(ToolOutput {
                    text: format!("{} media asset(s) in pool", compact_pool.len()),
                    structured: json!({ "media_pool": compact_pool }),
                    image_png_base64: None,
                    images_png_base64: Vec::new(),
                })
            }
        }
        "media.transcribe" => {
            let pid = req_str(&args, "project_id")?;
            let mid = req_str(&args, "media_id")?;
            let lang = args
                .get("language")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let words = backend.transcribe_media(pid, mid, lang).await?;
            Ok(ToolOutput {
                text: format!("Transcribed {} words", words.len()),
                structured: json!({ "word_count": words.len(), "words": words }),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "media.extract_keyframes" => {
            let pid = req_str(&args, "project_id")?;
            let mid = req_str(&args, "media_id")?;
            let ts: Vec<f64> = args
                .get("timestamps_sec")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|x| x.as_f64()).collect())
                .unwrap_or_else(|| vec![0.5, 2.5, 5.0]);
            let frames = backend.extract_keyframes(pid, mid, ts).await?;
            let metadata: Vec<Value> = frames
                .iter()
                .map(|f| json!({ "time_sec": f.time_sec }))
                .collect();
            let images: Vec<String> = frames.into_iter().map(|f| f.png_base64).collect();
            Ok(ToolOutput {
                text: format!("Extracted {} keyframe(s)", metadata.len()),
                structured: json!({ "keyframes": metadata }),
                image_png_base64: None,
                images_png_base64: images,
            })
        }
        "timeline.place_clip" => {
            let pid = req_str(&args, "project_id")?;
            let track_id = req_str(&args, "track_id")?.to_string();
            let clip_id = req_str(&args, "clip_id")?.to_string();
            let media_id = req_str(&args, "media_id")?.to_string();
            let start_sec = req_f64(&args, "start_sec")?;
            let duration_sec = req_f64(&args, "duration_sec")?;
            let source_in_sec = args
                .get("source_in_sec")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let label = args
                .get("label")
                .and_then(|v| v.as_str())
                .unwrap_or(&clip_id)
                .to_string();
            let ken_burns = args
                .get("ken_burns")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let scale = args.get("scale").and_then(|v| v.as_f64()).unwrap_or(1.0);
            let gain_db = args.get("gain_db").and_then(|v| v.as_f64()).unwrap_or(0.0);

            if !scale.is_finite() || scale <= 0.0 {
                return Err(AgentError::ToolError(
                    "scale must be a finite number > 0".to_string(),
                ));
            }
            if !source_in_sec.is_finite() || source_in_sec < 0.0 || !gain_db.is_finite() {
                return Err(AgentError::ToolError(
                    "source_in_sec and gain_db must be finite (source_in_sec >= 0)".to_string(),
                ));
            }

            let proj = backend.get_project(pid).await?;
            let media = proj
                .media_pool
                .iter()
                .find(|m| m.id == media_id)
                .ok_or_else(|| {
                    AgentError::ToolError(format!(
                        "media_id '{media_id}' does not exist in project media_pool"
                    ))
                })?;
            let track = proj
                .tracks
                .iter()
                .find(|t| t.id == track_id)
                .ok_or_else(|| AgentError::ToolError(format!("track '{track_id}' not found")))?;
            match (track.kind, media.kind) {
                (TrackKind::ARoll | TrackKind::BRoll, MediaKind::Video | MediaKind::Image) => {}
                (TrackKind::Voice | TrackKind::Music, MediaKind::Audio | MediaKind::Video) => {}
                _ => {
                    return Err(AgentError::ToolError(format!(
                        "media '{}' ({:?}) is incompatible with track '{}' ({:?})",
                        media.name, media.kind, track.id, track.kind
                    )));
                }
            }

            let explicit_reframe = parse_smart_reframe(args.get("smart_reframe"));
            let auto_reframe = if explicit_reframe.is_some() {
                explicit_reframe
            } else if matches!(track.kind, TrackKind::ARoll | TrackKind::BRoll)
                && matches!(media.kind, MediaKind::Video | MediaKind::Image)
                && let (Some(mw), Some(mh)) = (media.intelligence.width, media.intelligence.height)
                && mw > 0
                && mh > 0
            {
                let src_aspect = mw as f64 / mh as f64;
                let dst_aspect = proj.canvas.width as f64 / proj.canvas.height.max(1) as f64;
                if ((src_aspect / dst_aspect) - 1.0).abs() > 0.2 {
                    media.intelligence.default_reframe.clone()
                } else {
                    None
                }
            } else {
                None
            };

            let clip = Clip {
                id: clip_id,
                label,
                start_sec,
                duration_sec,
                source_in_sec,
                transform: Transform2D {
                    scale,
                    smart_reframe: auto_reframe,
                    ..Transform2D::default()
                },
                audio: AudioSettings {
                    gain_db,
                    ..AudioSettings::default()
                },
                payload: ClipKind::Media {
                    media_id,
                    ken_burns,
                },
                transition_in: None,
                playback_rate: None,
                speed_ramp: None,
            };
            let (res, _) = backend
                .apply_op(pid, TimelineCommand::PlaceClip { track_id, clip }, meta)
                .await?;
            Ok(ToolOutput {
                text: res.summary.clone(),
                structured: serde_json::to_value(&res).unwrap_or_default(),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "timeline.split_clip" => {
            let pid = req_str(&args, "project_id")?;
            let track_id = req_str(&args, "track_id")?.to_string();
            let clip_id = req_str(&args, "clip_id")?.to_string();
            let split_at_timeline_sec = req_f64(&args, "split_at_timeline_sec")?;
            let right_clip_id = req_str(&args, "right_clip_id")?.to_string();
            let (res, _) = backend
                .apply_op(
                    pid,
                    TimelineCommand::SplitClip {
                        track_id,
                        clip_id,
                        split_at_timeline_sec,
                        right_clip_id,
                    },
                    meta,
                )
                .await?;
            Ok(ToolOutput {
                text: res.summary.clone(),
                structured: serde_json::to_value(&res).unwrap_or_default(),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "timeline.trim_clip" => {
            let pid = req_str(&args, "project_id")?;
            let track_id = req_str(&args, "track_id")?.to_string();
            let clip_id = req_str(&args, "clip_id")?.to_string();
            let (res, _) = backend
                .apply_op(
                    pid,
                    TimelineCommand::TrimClip {
                        track_id,
                        clip_id,
                        new_start_sec: args.get("new_start_sec").and_then(|v| v.as_f64()),
                        new_duration_sec: args.get("new_duration_sec").and_then(|v| v.as_f64()),
                        new_source_in_sec: args.get("new_source_in_sec").and_then(|v| v.as_f64()),
                    },
                    meta,
                )
                .await?;
            Ok(ToolOutput {
                text: res.summary.clone(),
                structured: serde_json::to_value(&res).unwrap_or_default(),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "timeline.delete_clip" => {
            let pid = req_str(&args, "project_id")?;
            let track_id = req_str(&args, "track_id")?.to_string();
            let clip_id = req_str(&args, "clip_id")?.to_string();
            let (res, _) = backend
                .apply_op(pid, TimelineCommand::DeleteClip { track_id, clip_id }, meta)
                .await?;
            Ok(ToolOutput {
                text: res.summary.clone(),
                structured: serde_json::to_value(&res).unwrap_or_default(),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "timeline.set_transform" => {
            let pid = req_str(&args, "project_id")?;
            let track_id = req_str(&args, "track_id")?.to_string();
            let clip_id = req_str(&args, "clip_id")?.to_string();
            let proj = backend.get_project(pid).await?;
            let existing_clip = proj
                .tracks
                .iter()
                .find(|t| t.id == track_id)
                .and_then(|t| t.clips.iter().find(|c| c.id == clip_id));
            let is_gfx_overlay = matches!(track_id.as_str(), "g1" | "t2")
                && existing_clip.is_some_and(|c| matches!(c.payload, ClipKind::Gfx { .. }));
            let existing = existing_clip
                .map(|c| c.transform.clone())
                .unwrap_or_default();
            let transform = Transform2D {
                x: args.get("x").and_then(|v| v.as_f64()).unwrap_or(existing.x),
                y: args.get("y").and_then(|v| v.as_f64()).unwrap_or(existing.y),
                scale: args
                    .get("scale")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(existing.scale),
                rotation_deg: args
                    .get("rotation_deg")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(existing.rotation_deg),
                opacity: args
                    .get("opacity")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(existing.opacity),
                smart_reframe: args
                    .get("smart_reframe")
                    .and_then(|v| parse_smart_reframe(Some(v)))
                    .or(existing.smart_reframe),
            };
            let applied_scale = transform.scale;
            let (res, _) = backend
                .apply_op(
                    pid,
                    TimelineCommand::UpdateClipTransform {
                        track_id: track_id.clone(),
                        clip_id,
                        transform,
                    },
                    meta,
                )
                .await?;
            let mut structured = serde_json::to_value(&res).unwrap_or_default();
            if is_gfx_overlay
                && applied_scale.is_finite()
                && applied_scale < 0.99
                && let Some(obj) = structured.as_object_mut()
            {
                let min_authored_font_px = (14.0 / applied_scale.max(0.25)).ceil() as u32;
                obj.insert(
                    "scale_font_floor_warning".to_string(),
                    json!(format!(
                        "Track '{track_id}' GFX transform.scale={applied_scale:.2} scales rendered CSS font sizes; keep authored font-size >= {min_authored_font_px}px so rendered size stays >= 14px CSS."
                    )),
                );
            }
            Ok(ToolOutput {
                text: res.summary.clone(),
                structured,
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "timeline.set_transition" => {
            let pid = req_str(&args, "project_id")?;
            let track_id = req_str(&args, "track_id")?.to_string();
            let clip_id = req_str(&args, "clip_id")?.to_string();
            let transition_in = match args.get("kind").and_then(|v| v.as_str()) {
                None => None,
                Some(raw_kind) => {
                    let kind: solaris_core_ir::TransitionKind =
                        serde_json::from_value(serde_json::Value::String(raw_kind.to_string()))
                            .map_err(|_| {
                                AgentError::ToolError(format!(
                                    "unknown transition kind '{raw_kind}'"
                                ))
                            })?;
                    let duration_sec = args
                        .get("duration_sec")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.4);
                    Some(solaris_core_ir::TransitionSpec { kind, duration_sec })
                }
            };
            let (res, _) = backend
                .apply_op(
                    pid,
                    TimelineCommand::SetClipTransition {
                        track_id,
                        clip_id,
                        transition_in,
                    },
                    meta,
                )
                .await?;
            Ok(ToolOutput {
                text: res.summary.clone(),
                structured: serde_json::to_value(&res).unwrap_or_default(),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "timeline.set_speed" => {
            let pid = req_str(&args, "project_id")?;
            let track_id = req_str(&args, "track_id")?.to_string();
            let clip_id = req_str(&args, "clip_id")?.to_string();
            let playback_rate = args.get("playback_rate").and_then(|v| v.as_f64());
            let speed_ramp = match args.get("speed_ramp").and_then(|v| v.as_str()) {
                None => None,
                Some(raw_ramp) => {
                    let ramp: solaris_core_ir::SpeedRampPreset =
                        serde_json::from_value(serde_json::Value::String(raw_ramp.to_string()))
                            .map_err(|_| {
                                AgentError::ToolError(format!("unknown speed_ramp '{raw_ramp}'"))
                            })?;
                    Some(ramp)
                }
            };
            let (res, _) = backend
                .apply_op(
                    pid,
                    TimelineCommand::SetClipSpeed {
                        track_id,
                        clip_id,
                        playback_rate,
                        speed_ramp,
                    },
                    meta,
                )
                .await?;
            Ok(ToolOutput {
                text: res.summary.clone(),
                structured: serde_json::to_value(&res).unwrap_or_default(),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "timeline.batch" => {
            let pid = req_str(&args, "project_id")?;
            let dry_run = args
                .get("dry_run")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let summary = args
                .get("summary")
                .and_then(|v| v.as_str())
                .unwrap_or("Batch timeline edit")
                .to_string();
            let raw_cmds = args
                .get("commands")
                .and_then(|v| v.as_array())
                .ok_or_else(|| AgentError::ToolError("missing 'commands' array".to_string()))?;
            let command_count = raw_cmds.len();

            if dry_run {
                let proj = backend.get_project(pid).await?;
                let mut sim_engine = solaris_core_ir::ProjectEngine::new(proj);
                let mut errors: Vec<String> = Vec::new();
                if raw_cmds.is_empty() {
                    errors.push("batch commands array cannot be empty".to_string());
                }
                for (idx, raw_cmd) in raw_cmds.iter().enumerate() {
                    match serde_json::from_value::<TimelineCommand>(raw_cmd.clone()) {
                        Err(e) => {
                            errors.push(format!("command[{idx}]: invalid TimelineCommand: {e}"));
                        }
                        Ok(TimelineCommand::Batch { .. }) => {
                            errors.push(format!("command[{idx}]: nested Batch is not allowed"));
                        }
                        Ok(cmd) => {
                            if let Err(e) = sim_engine.apply(cmd, meta.clone()) {
                                errors.push(format!("command[{idx}]: {e}"));
                            }
                        }
                    }
                }
                let valid = errors.is_empty();
                let preview_duration_sec = sim_engine.project().duration_sec();
                return Ok(ToolOutput {
                    text: if valid {
                        format!(
                            "Dry-run valid: {command_count} command(s), preview_duration_sec={preview_duration_sec:.2}s"
                        )
                    } else {
                        format!(
                            "Dry-run failed: {} error(s) across {command_count} command(s)",
                            errors.len()
                        )
                    },
                    structured: json!({
                        "dry_run": true,
                        "valid": valid,
                        "command_count": command_count,
                        "preview_duration_sec": preview_duration_sec,
                        "errors": errors,
                    }),
                    image_png_base64: None,
                    images_png_base64: Vec::new(),
                });
            }

            let mut commands: Vec<TimelineCommand> = Vec::with_capacity(command_count);
            for (idx, raw_cmd) in raw_cmds.iter().enumerate() {
                let cmd: TimelineCommand =
                    serde_json::from_value(raw_cmd.clone()).map_err(|e| {
                        AgentError::ToolError(format!(
                            "command[{idx}]: invalid TimelineCommand: {e}"
                        ))
                    })?;
                commands.push(cmd);
            }
            let (res, _) = backend
                .apply_op(
                    pid,
                    TimelineCommand::Batch {
                        commands,
                        summary: Some(summary),
                    },
                    meta,
                )
                .await?;
            Ok(ToolOutput {
                text: res.summary.clone(),
                structured: serde_json::to_value(&res).unwrap_or_default(),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "timeline.inspect_clip" => {
            let pid = req_str(&args, "project_id")?;
            let track_id = req_str(&args, "track_id")?;
            let clip_id = req_str(&args, "clip_id")?;
            let proj = backend.get_project(pid).await?;
            let track = proj
                .tracks
                .iter()
                .find(|t| t.id == track_id)
                .ok_or_else(|| AgentError::ToolError(format!("track '{track_id}' not found")))?;
            let clip = track
                .clips
                .iter()
                .find(|c| c.id == clip_id)
                .ok_or_else(|| {
                    AgentError::ToolError(format!(
                        "clip '{clip_id}' not found on track '{track_id}'"
                    ))
                })?;

            let track_locked = track.locked;
            let mut reasons_disabled: Vec<String> = Vec::new();
            if track_locked {
                reasons_disabled.push("track is locked".to_string());
            }
            let can_edit = reasons_disabled.is_empty();

            let clip_end = clip.start_sec + clip.duration_sec;
            let overlaps: Vec<Value> = track
                .clips
                .iter()
                .filter(|other| {
                    other.id != clip.id
                        && other.start_sec < clip_end - 1e-6
                        && (other.start_sec + other.duration_sec) > clip.start_sec + 1e-6
                })
                .map(|other| {
                    json!({
                        "clip_id": other.id,
                        "start_sec": other.start_sec,
                        "duration_sec": other.duration_sec,
                    })
                })
                .collect();

            Ok(ToolOutput {
                text: format!(
                    "Clip '{}' on '{}' (can_edit={}, locked={}, overlaps={})",
                    clip.id,
                    track.id,
                    can_edit,
                    track_locked,
                    overlaps.len()
                ),
                structured: json!({
                    "clip_id": clip.id,
                    "track_id": track.id,
                    "can_edit": can_edit,
                    "reasons_disabled": reasons_disabled,
                    "track_locked": track_locked,
                    "overlaps": overlaps,
                    "duration_sec": clip.duration_sec,
                    "start_sec": clip.start_sec,
                    "playback_rate": clip.playback_rate,
                    "has_transition_in": clip.transition_in.is_some(),
                }),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "color.set_grade" => {
            let pid = req_str(&args, "project_id")?;
            let proj = backend.get_project(pid).await?;
            let track_id = args
                .get("track_id")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let clip_id = args
                .get("clip_id")
                .and_then(|v| v.as_str())
                .map(str::to_string);

            let mut grade: ColorGrade = match (&track_id, &clip_id) {
                (Some(tid), Some(cid)) => proj
                    .tracks
                    .iter()
                    .find(|t| t.id == *tid)
                    .and_then(|t| t.clips.iter().find(|c| c.id == *cid))
                    .and_then(|c| match &c.payload {
                        ClipKind::Grade { grade } => Some(grade.clone()),
                        _ => None,
                    })
                    .unwrap_or_else(|| proj.active_grade.clone()),
                _ => proj.active_grade,
            };

            apply_color_grade_patch(&mut grade, &args, false);
            let (res, _) = backend
                .apply_op(
                    pid,
                    TimelineCommand::SetColorGrade {
                        grade,
                        track_id,
                        clip_id,
                    },
                    meta,
                )
                .await?;
            Ok(ToolOutput {
                text: res.summary.clone(),
                structured: serde_json::to_value(&res).unwrap_or_default(),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "color.compare_looks" => {
            let pid = req_str(&args, "project_id")?;
            let proj = backend.get_project(pid).await?;
            let time_sec = args
                .get("time_sec")
                .and_then(|v| v.as_f64())
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or(0.5);
            let presets: Vec<String> = args
                .get("presets")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .filter(|v: &Vec<String>| !v.is_empty())
                .unwrap_or_else(|| {
                    vec![
                        "solar-warm".to_string(),
                        "teal-orange".to_string(),
                        "noir-contrast".to_string(),
                        "clean-editorial".to_string(),
                        "vintage-film".to_string(),
                    ]
                });
            let tile_width = args
                .get("tile_width")
                .and_then(|v| v.as_u64())
                .map(|v| (v as u32).clamp(120, 640))
                .unwrap_or(320);

            let tmp_png = std::env::temp_dir().join(format!(
                "solaris_compare_looks_{}.png",
                uuid::Uuid::new_v4()
            ));
            let toolchain = solaris_media_engine::MediaToolchain::from_env();
            let presets_clone = presets.clone();
            let tmp_png_clone = tmp_png.clone();
            let render_res = tokio::task::spawn_blocking(move || {
                solaris_media_engine::render_look_comparison_sheet(
                    &toolchain,
                    &proj,
                    time_sec,
                    &presets_clone,
                    &tmp_png_clone,
                    tile_width,
                )
            })
            .await
            .map_err(|e| AgentError::ToolError(format!("compare_looks task failed: {e}")))?;

            match render_res {
                Ok(out_path) => {
                    let bytes = std::fs::read(&out_path).map_err(|e| {
                        AgentError::ToolError(format!("failed to read look sheet: {e}"))
                    })?;
                    let _ = std::fs::remove_file(&out_path);
                    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                    Ok(ToolOutput {
                        text: format!(
                            "Rendered look comparison sheet at {time_sec:.2}s for presets: {}",
                            presets.join(", ")
                        ),
                        structured: json!({
                            "time_sec": time_sec,
                            "presets": presets,
                            "tile_width": tile_width,
                        }),
                        image_png_base64: Some(b64),
                        images_png_base64: Vec::new(),
                    })
                }
                Err(solaris_media_engine::MediaError::ToolchainUnavailable(msg)) => {
                    Ok(ToolOutput {
                        text: format!("Look comparison unavailable: {msg}"),
                        structured: json!({
                            "available": false,
                            "reason": msg,
                            "presets": presets,
                        }),
                        image_png_base64: None,
                        images_png_base64: Vec::new(),
                    })
                }
                Err(e) => Err(AgentError::ToolError(format!(
                    "failed to render look comparison sheet: {e}"
                ))),
            }
        }
        "color.place_grade_clip" => {
            let pid = req_str(&args, "project_id")?;
            let clip_id = req_str(&args, "clip_id")?.to_string();
            let start_sec = req_f64(&args, "start_sec")?;
            let duration_sec = req_f64(&args, "duration_sec")?;
            let label = args
                .get("label")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("FX Grade")
                .to_string();
            let mut grade = ColorGrade::default();
            apply_color_grade_patch(&mut grade, &args, true);
            let clip = Clip {
                id: clip_id,
                label,
                start_sec,
                duration_sec,
                source_in_sec: 0.0,
                transform: Transform2D::default(),
                audio: AudioSettings::default(),
                payload: ClipKind::Grade { grade },
                transition_in: None,
                playback_rate: None,
                speed_ramp: None,
            };
            let (res, _) = backend
                .apply_op(
                    pid,
                    TimelineCommand::PlaceClip {
                        track_id: "fx".to_string(),
                        clip,
                    },
                    meta,
                )
                .await?;
            Ok(ToolOutput {
                text: res.summary.clone(),
                structured: serde_json::to_value(&res).unwrap_or_default(),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "color.get_scope_stats" => {
            let pid = req_str(&args, "project_id")?;
            let proj = backend.get_project(pid).await?;
            let brand = backend.get_brand(&proj.brand_playbook_id).await.ok();
            let log_assets: Vec<String> = proj
                .media_pool
                .iter()
                .filter(|m| m.intelligence.is_log_footage)
                .map(|m| m.name.clone())
                .collect();
            let stats = json!({
                "active_grade": proj.active_grade,
                "brand_default_lut": brand.and_then(|b| b.default_lut),
                "log_footage_assets": log_assets,
            });
            Ok(ToolOutput {
                text: format!("Color scope telemetry for '{}'", proj.name),
                structured: stats,
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "captions.generate_from_transcript" => {
            let pid = req_str(&args, "project_id")?;
            let track_id = optional_non_empty_str(&args, "track_id")?
                .unwrap_or("t1")
                .to_string();
            let proj = backend.get_project(pid).await?;
            let target_track = resolve_text_track(&proj, &track_id)?;
            let track_code = target_track.code.clone();
            let brand = backend.get_brand(&proj.brand_playbook_id).await.ok();
            let preset: CaptionPreset =
                parse_optional_enum(&args, "preset")?.unwrap_or(CaptionPreset::NeonGlow);
            let words_per_burst = args
                .get("words_per_burst")
                .and_then(|v| v.as_u64())
                .unwrap_or(3)
                .clamp(1, 6) as usize;

            // Map against BOTH V1 (A-Roll) and A1 (Voiceover) tracks, deduplicating identical
            // (media_id, start_sec, source_in_sec) spans so words are never double-emitted.
            let raw_speech_clips: Vec<&Clip> = proj
                .tracks
                .iter()
                .filter(|t| t.id == "v1" || t.id == "a1")
                .flat_map(|t| t.clips.iter())
                .collect();
            let mut seen_spans: HashSet<(String, i64, i64)> = HashSet::new();
            let mut speech_clips: Vec<&Clip> = Vec::new();
            for clip in raw_speech_clips {
                if let ClipKind::Media { media_id, .. } = &clip.payload {
                    let key = (
                        media_id.clone(),
                        (clip.start_sec * 1000.0).round() as i64,
                        (clip.source_in_sec * 1000.0).round() as i64,
                    );
                    if seen_spans.insert(key) {
                        speech_clips.push(clip);
                    }
                }
            }

            let target_assets: Vec<&MediaAsset> =
                if let Some(mid) = args.get("media_id").and_then(|v| v.as_str()) {
                    let Some(asset) = proj.media_pool.iter().find(|m| m.id == mid) else {
                        return Err(AgentError::ToolError(format!(
                            "media '{mid}' not found in project media_pool"
                        )));
                    };
                    if asset.intelligence.transcript.is_empty() {
                        return Err(AgentError::ToolError(
                            "media asset has an empty transcript".to_string(),
                        ));
                    }
                    vec![asset]
                } else {
                    let mut seen_media: HashSet<&str> = HashSet::new();
                    let mut placed_transcribed: Vec<&MediaAsset> = Vec::new();
                    for clip in &speech_clips {
                        if let ClipKind::Media { media_id, .. } = &clip.payload
                            && seen_media.insert(media_id.as_str())
                            && let Some(asset) = proj.media_pool.iter().find(|m| {
                                m.id == *media_id && !m.intelligence.transcript.is_empty()
                            })
                        {
                            placed_transcribed.push(asset);
                        }
                    }
                    if !placed_transcribed.is_empty() {
                        placed_transcribed
                    } else {
                        proj.media_pool
                            .iter()
                            .filter(|m| !m.intelligence.transcript.is_empty())
                            .collect()
                    }
                };

            if target_assets.is_empty() {
                return Err(AgentError::ToolError(
                    "no media asset with transcript found; run media.transcribe first".to_string(),
                ));
            }

            let mut timeline_words: Vec<TranscriptWord> = Vec::new();
            for asset in &target_assets {
                let mapped = map_transcript_to_timeline(
                    &asset.intelligence.transcript,
                    &asset.id,
                    &speech_clips,
                );
                timeline_words.extend(mapped);
            }
            timeline_words.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));

            if timeline_words.is_empty() {
                return Err(AgentError::ToolError(format!(
                    "no transcript words mapped to placed V1/A1 clip ranges; existing {track_code} captions were preserved"
                )));
            }

            let (font_family, highlight_color) =
                resolve_caption_style_defaults(&args, preset, brand.as_ref())?;

            let bursts = split_caption_bursts(&timeline_words, words_per_burst, 0.6);
            let clips = build_caption_clips_from_bursts(
                bursts,
                "cap",
                0.20,
                preset,
                &font_family,
                &highlight_color,
            );
            if clips.is_empty() {
                return Err(AgentError::ToolError(format!(
                    "captions.generate_from_transcript produced 0 caption clips; existing {track_code} captions were preserved"
                )));
            }

            let mut batch_cmds: Vec<TimelineCommand> = Vec::new();
            // Replace existing caption clips on the target text track so regenerating never stacks duplicates
            for old_id in target_track
                .clips
                .iter()
                .filter(|c| matches!(c.payload, ClipKind::Caption { .. }))
                .map(|c| c.id.clone())
            {
                batch_cmds.push(TimelineCommand::DeleteClip {
                    track_id: track_id.clone(),
                    clip_id: old_id,
                });
            }

            let placed = clips.len();
            for clip in clips {
                batch_cmds.push(TimelineCommand::PlaceClip {
                    track_id: track_id.clone(),
                    clip,
                });
            }
            for chunk in batch_cmds.chunks(256) {
                backend
                    .apply_op(
                        pid,
                        TimelineCommand::Batch {
                            commands: chunk.to_vec(),
                            summary: Some(format!(
                                "Placed {placed} caption burst(s) on {track_code}"
                            )),
                        },
                        meta.clone(),
                    )
                    .await?;
            }

            Ok(ToolOutput {
                text: format!("Placed {placed} caption burst(s) on {track_code}"),
                structured: json!({ "placed_count": placed, "track_id": track_id }),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "captions.set_style" => {
            let pid = req_str(&args, "project_id")?;
            let track_id = optional_non_empty_str(&args, "track_id")?
                .unwrap_or("t1")
                .to_string();
            let preset: CaptionPreset = args
                .get("preset")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .ok_or_else(|| AgentError::ToolError("invalid caption preset".to_string()))?;
            let font_arg = optional_non_empty_str(&args, "font_family")?;
            let highlight_arg = optional_non_empty_str(&args, "highlight_color")?;
            let proj = backend.get_project(pid).await?;
            let target_track = resolve_text_track(&proj, &track_id)?;
            let track_code = target_track.code.clone();
            let mut batch_cmds: Vec<TimelineCommand> = Vec::new();
            for clip in &target_track.clips {
                if let ClipKind::Caption { caption } = &clip.payload {
                    let mut next = caption.clone();
                    apply_caption_style_patch(&mut next, Some(preset), font_arg, highlight_arg);
                    batch_cmds.push(TimelineCommand::UpdateCaptionClip {
                        track_id: track_id.clone(),
                        clip_id: clip.id.clone(),
                        caption: next,
                    });
                }
            }
            let updated = batch_cmds.len();
            if !batch_cmds.is_empty() {
                for chunk in batch_cmds.chunks(256) {
                    backend
                        .apply_op(
                            pid,
                            TimelineCommand::Batch {
                                commands: chunk.to_vec(),
                                summary: Some(format!(
                                    "Updated style on {updated} caption clip(s) on {track_code}"
                                )),
                            },
                            meta.clone(),
                        )
                        .await?;
                }
            }
            Ok(ToolOutput {
                text: format!("Updated style on {updated} caption clip(s) on {track_code}"),
                structured: json!({ "updated_count": updated, "track_id": track_id }),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "captions.place_script" => {
            let pid = req_str(&args, "project_id")?;
            let track_id = optional_non_empty_str(&args, "track_id")?
                .unwrap_or("t1")
                .to_string();
            let proj = backend.get_project(pid).await?;
            let target_track = resolve_text_track(&proj, &track_id)?;
            let track_code = target_track.code.clone();
            let brand = backend.get_brand(&proj.brand_playbook_id).await.ok();
            let preset: CaptionPreset =
                parse_optional_enum(&args, "preset")?.unwrap_or(CaptionPreset::NeonGlow);
            let words_per_burst = args
                .get("words_per_burst")
                .and_then(|v| v.as_u64())
                .unwrap_or(3)
                .clamp(1, 6) as usize;
            let cap_y = args
                .get("y")
                .and_then(|v| v.as_f64())
                .filter(|v| v.is_finite())
                .unwrap_or(0.24)
                .clamp(-0.32, 0.32);
            let replace_existing = match args.get("replace_existing") {
                None | Some(Value::Null) => true,
                Some(Value::Bool(b)) => *b,
                Some(_) => {
                    return Err(AgentError::ToolError(
                        "invalid argument 'replace_existing': expected boolean".to_string(),
                    ));
                }
            };

            let segments = args
                .get("segments")
                .and_then(|v| v.as_array())
                .filter(|a| !a.is_empty())
                .ok_or_else(|| {
                    AgentError::ToolError(
                        "captions.place_script requires a non-empty 'segments' array".to_string(),
                    )
                })?;

            // Pre-validate ALL segments BEFORE modifying T1 so invalid input never deletes existing captions.
            let truncated_segments = segments.len().saturating_sub(64);
            struct ParsedSegment {
                start_sec: f64,
                dur_sec: f64,
                tokens: Vec<String>,
            }
            let mut parsed_segments: Vec<ParsedSegment> = Vec::new();
            for (seg_idx, seg) in segments.iter().enumerate() {
                let start_sec = seg
                    .get("start_sec")
                    .and_then(|v| v.as_f64())
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .ok_or_else(|| {
                        AgentError::ToolError(format!(
                            "segment {seg_idx} missing valid start_sec >= 0"
                        ))
                    })?;
                let dur_sec = seg
                    .get("duration_sec")
                    .and_then(|v| v.as_f64())
                    .filter(|v| v.is_finite() && *v > 0.05)
                    .ok_or_else(|| {
                        AgentError::ToolError(format!(
                            "segment {seg_idx} missing valid duration_sec > 0.05"
                        ))
                    })?;
                if !(start_sec + dur_sec).is_finite() {
                    return Err(AgentError::ToolError(format!(
                        "segment {seg_idx} has non-finite end time (start_sec + duration_sec)"
                    )));
                }
                if seg_idx >= 64 {
                    continue;
                }
                let text = seg
                    .get("text")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                let tokens = tokenize_caption_text(text);
                if tokens.is_empty() {
                    continue;
                }
                parsed_segments.push(ParsedSegment {
                    start_sec,
                    dur_sec,
                    tokens,
                });
            }

            if parsed_segments.is_empty() {
                return Err(AgentError::ToolError(
                    "captions.place_script produced 0 words from segments".to_string(),
                ));
            }
            parsed_segments.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));

            // Prevent overlapping segments: trim earlier segment when there is room, else advance later start.
            for i in 1..parsed_segments.len() {
                let prev_start = parsed_segments[i - 1].start_sec;
                let prev_end = prev_start + parsed_segments[i - 1].dur_sec;
                if parsed_segments[i].start_sec < prev_end {
                    if parsed_segments[i].start_sec >= prev_start + 0.10 {
                        parsed_segments[i - 1].dur_sec =
                            (parsed_segments[i].start_sec - prev_start).max(0.06);
                    } else {
                        parsed_segments[i].start_sec = prev_end;
                    }
                }
            }

            // Build word timings strictly clamped within each segment's [start_sec, seg_end].
            let mut segment_word_groups: Vec<Vec<TranscriptWord>> =
                Vec::with_capacity(parsed_segments.len());
            for seg in &parsed_segments {
                let seg_end = seg.start_sec + seg.dur_sec;
                let seg_end_r = (seg_end * 1000.0).round() / 1000.0;
                let step = seg.dur_sec / (seg.tokens.len() as f64);
                let mut seg_words = Vec::with_capacity(seg.tokens.len());
                for (wi, tok) in seg.tokens.iter().enumerate() {
                    let ws = seg.start_sec + (wi as f64) * step;
                    let we = if wi + 1 == seg.tokens.len() {
                        seg_end
                    } else {
                        (ws + step).min(seg_end)
                    };
                    let ws_r = ((ws * 1000.0).round() / 1000.0).min(seg_end_r);
                    let we_r = ((we * 1000.0).round() / 1000.0).clamp(ws_r, seg_end_r);
                    seg_words.push(TranscriptWord {
                        word: tok.clone(),
                        start_sec: ws_r,
                        end_sec: we_r,
                    });
                }
                segment_word_groups.push(seg_words);
            }

            let (font_family, highlight_color) =
                resolve_caption_style_defaults(&args, preset, brand.as_ref())?;

            // Pre-build and validate all bursts & clips BEFORE touching existing T1 clips.
            let bursts: Vec<Vec<&TranscriptWord>> = segment_word_groups
                .iter()
                .flat_map(|seg_words| split_caption_bursts(seg_words, words_per_burst, 0.35))
                .collect();
            let clips = build_caption_clips_from_bursts(
                bursts,
                "cap-script",
                cap_y,
                preset,
                &font_family,
                &highlight_color,
            );
            if clips.is_empty() {
                return Err(AgentError::ToolError(
                    "captions.place_script produced 0 caption clips".to_string(),
                ));
            }

            let mut batch_cmds: Vec<TimelineCommand> = Vec::new();
            if replace_existing {
                for old_id in target_track
                    .clips
                    .iter()
                    .filter(|c| matches!(c.payload, ClipKind::Caption { .. }))
                    .map(|c| c.id.clone())
                {
                    batch_cmds.push(TimelineCommand::DeleteClip {
                        track_id: track_id.clone(),
                        clip_id: old_id,
                    });
                }
            }

            let placed = clips.len();
            for clip in clips {
                batch_cmds.push(TimelineCommand::PlaceClip {
                    track_id: track_id.clone(),
                    clip,
                });
            }
            for chunk in batch_cmds.chunks(256) {
                backend
                    .apply_op(
                        pid,
                        TimelineCommand::Batch {
                            commands: chunk.to_vec(),
                            summary: Some(format!(
                                "Placed {placed} scripted caption burst(s) on {track_code}"
                            )),
                        },
                        meta.clone(),
                    )
                    .await?;
            }

            Ok(ToolOutput {
                text: format!("Placed {placed} scripted caption burst(s) on {track_code}"),
                structured: json!({
                    "placed_count": placed,
                    "truncated_segments": truncated_segments,
                    "track_id": track_id,
                }),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "assets.search" => {
            let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let category = args.get("category").and_then(|v| v.as_str());
            let all = backend.list_assets().await?;
            let filtered = crate::tools::asset_search::search_assets(all, query, category);
            Ok(ToolOutput {
                text: format!("Found {} matching GFX asset(s)", filtered.len()),
                structured: json!({ "assets": filtered }),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "assets.save" => {
            let asset_id = req_str(&args, "id")?;
            validate_safe_id(asset_id)?;
            let html_source = req_str(&args, "html_source")?.to_string();
            let lint = lint_gfx_html(&html_source);
            if !lint.valid {
                return Err(AgentError::ToolError(format!(
                    "GFX HTML failed lint: {}",
                    lint.errors.join("; ")
                )));
            }
            let asset = SavedCodeAsset {
                id: asset_id.to_string(),
                name: req_str(&args, "name")?.to_string(),
                category: args
                    .get("category")
                    .and_then(|v| v.as_str())
                    .unwrap_or("custom")
                    .to_string(),
                tags: args
                    .get("tags")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default(),
                props_schema: args
                    .get("props_schema")
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
                default_props: args
                    .get("default_props")
                    .cloned()
                    .unwrap_or_else(|| json!({})),
                html_source,
                default_duration_sec: args
                    .get("default_duration_sec")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(3.0),
                created_at: chrono::Utc::now(),
            };
            validate_single_asset(&asset).map_err(AgentError::ToolError)?;
            let saved = backend.save_asset(asset).await?;
            Ok(ToolOutput {
                text: format!("Saved GFX asset '{}' ({})", saved.name, saved.id),
                structured: serde_json::to_value(&saved).unwrap_or_default(),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "gfx.lint_html" => {
            let html = req_str(&args, "html")?;
            let report = lint_gfx_html(html);
            Ok(ToolOutput {
                text: if report.valid {
                    "GFX HTML passed deterministic lint".to_string()
                } else {
                    format!("GFX lint failed: {}", report.errors.join("; "))
                },
                structured: serde_json::to_value(&report).unwrap_or_default(),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "gfx.update_clip" => {
            let pid = req_str(&args, "project_id")?;
            let clip_id = req_str(&args, "clip_id")?.to_string();
            let req_track_id = optional_non_empty_str(&args, "track_id")?;
            let proj = backend.get_project(pid).await?;
            let (track_id, existing) = if let Some(tid) = req_track_id {
                let track = resolve_overlay_track(&proj, tid)?;
                let clip = track
                    .clips
                    .iter()
                    .find(|c| c.id == clip_id)
                    .cloned()
                    .ok_or_else(|| {
                        AgentError::ToolError(format!("{} clip '{clip_id}' not found", track.code))
                    })?;
                (track.id.clone(), clip)
            } else {
                let mut overlay_tracks: Vec<&Track> = proj
                    .tracks
                    .iter()
                    .filter(|t| matches!(t.kind, TrackKind::Gfx | TrackKind::Text))
                    .collect();
                overlay_tracks.sort_by_key(|t| match t.id.as_str() {
                    "g1" => 0,
                    "t2" => 1,
                    "t1" => 2,
                    _ => 3,
                });
                overlay_tracks
                    .into_iter()
                    .find_map(|t| {
                        t.clips
                            .iter()
                            .find(|c| c.id == clip_id)
                            .cloned()
                            .map(|c| (t.id.clone(), c))
                    })
                    .ok_or_else(|| {
                        AgentError::ToolError(format!("GFX clip '{clip_id}' not found on G1/T2/T1"))
                    })?
            };
            let ClipKind::Gfx { gfx } = &existing.payload else {
                return Err(AgentError::ToolError(format!(
                    "clip '{clip_id}' is not a GFX clip"
                )));
            };
            let opt_num = |key: &str| {
                args.get(key)
                    .and_then(|v| v.as_f64())
                    .filter(|v| v.is_finite())
            };
            let label = args
                .get("label")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| existing.label.clone());
            let start_sec = opt_num("start_sec").unwrap_or(existing.start_sec);
            let duration_sec = opt_num("duration_sec").unwrap_or(existing.duration_sec);
            let mut next_gfx = gfx.clone();
            let mut inline_html = extract_inline_html(&args);
            if let Some(aid) = args
                .get("asset_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let found = backend
                    .list_assets()
                    .await?
                    .into_iter()
                    .find(|a| a.id == aid)
                    .ok_or_else(|| {
                        AgentError::ToolError(format!("unknown GFX asset_id '{aid}'"))
                    })?;
                if inline_html.is_none() {
                    inline_html = Some(found.html_source);
                }
                next_gfx.props = deep_merge_json(&found.default_props, &next_gfx.props);
                next_gfx.asset_id = Some(aid.to_string());
            }
            let mut lint_advisory_warnings = Vec::new();
            if let Some(html) = inline_html {
                lint_advisory_warnings = validate_gfx_html_for_tool(&html)?;
                next_gfx.inline_html = Some(html);
            }
            match args.get("props") {
                None | Some(Value::Null) => {}
                Some(v @ Value::Object(_)) => next_gfx.props = deep_merge_json(&next_gfx.props, v),
                Some(_) => {
                    return Err(AgentError::ToolError(
                        "invalid argument 'props': expected JSON object".to_string(),
                    ));
                }
            }
            if let Some(ma) = parse_motion_assertions(&args)? {
                next_gfx.motion_assertions = ma;
            }
            // Replace in place under the SAME clip_id as one atomic, single-undo op.
            let mut commands = vec![
                TimelineCommand::DeleteClip {
                    track_id: track_id.clone(),
                    clip_id: clip_id.clone(),
                },
                TimelineCommand::PlaceGfx {
                    track_id: track_id.clone(),
                    clip_id: clip_id.clone(),
                    label: label.clone(),
                    start_sec,
                    duration_sec,
                    gfx: next_gfx,
                },
                TimelineCommand::UpdateClipTransform {
                    track_id: track_id.clone(),
                    clip_id: clip_id.clone(),
                    transform: existing.transform.clone(),
                },
            ];
            push_restore_clip_metadata(&mut commands, &track_id, &clip_id, &existing);
            let (res, updated_project) = backend
                .apply_op(
                    pid,
                    TimelineCommand::Batch {
                        commands,
                        summary: Some(format!("updated GFX '{label}'")),
                    },
                    meta.clone(),
                )
                .await?;
            Ok(finalize_gfx_tool_with_preflight(
                backend,
                pid,
                &updated_project,
                &clip_id,
                &meta,
                res,
                &lint_advisory_warnings,
            )
            .await)
        }
        "captions.update_clip" => {
            let pid = req_str(&args, "project_id")?;
            let clip_id = req_str(&args, "clip_id")?.to_string();
            let req_track_id = optional_non_empty_str(&args, "track_id")?;
            let proj = backend.get_project(pid).await?;
            let (track_id, clip) = if let Some(tid) = req_track_id {
                let track = resolve_text_track(&proj, tid)?;
                let clip = track
                    .clips
                    .iter()
                    .find(|c| c.id == clip_id)
                    .ok_or_else(|| {
                        AgentError::ToolError(format!("{} clip '{clip_id}' not found", track.code))
                    })?;
                (track.id.clone(), clip)
            } else {
                proj.tracks
                    .iter()
                    .filter(|t| t.kind == TrackKind::Text)
                    .find_map(|t| {
                        t.clips
                            .iter()
                            .find(|c| c.id == clip_id)
                            .map(|c| (t.id.clone(), c))
                    })
                    .ok_or_else(|| {
                        AgentError::ToolError(format!("Text clip '{clip_id}' not found on T1/T2"))
                    })?
            };
            let ClipKind::Caption { caption } = &clip.payload else {
                return Err(AgentError::ToolError(format!(
                    "clip '{clip_id}' is not a caption clip"
                )));
            };
            let mut next = caption.clone();
            let mut batch_cmds: Vec<TimelineCommand> = Vec::new();
            if let Some(text) = args
                .get("text")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                next.words = retime_caption_words(&caption.words, text, clip);
            }
            let preset = parse_optional_enum::<CaptionPreset>(&args, "preset")?;
            let font_arg = optional_non_empty_str(&args, "font_family")?;
            let highlight_arg = optional_non_empty_str(&args, "highlight_color")?;
            apply_caption_style_patch(&mut next, preset, font_arg, highlight_arg);
            batch_cmds.push(TimelineCommand::UpdateCaptionClip {
                track_id,
                clip_id,
                caption: next,
            });
            let (res, _) = backend.apply_op(pid, batch_cmds.remove(0), meta).await?;
            Ok(ToolOutput {
                text: res.summary.clone(),
                structured: serde_json::to_value(&res).unwrap_or_default(),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "gfx.place" => {
            let pid = req_str(&args, "project_id")?;
            let track_id = optional_non_empty_str(&args, "track_id")?
                .unwrap_or("g1")
                .to_string();
            let clip_id = req_str(&args, "clip_id")?.to_string();
            let label = req_str(&args, "label")?.to_string();
            let start_sec = req_f64(&args, "start_sec")?;
            let duration_sec = req_f64(&args, "duration_sec")?;
            let proj = backend.get_project(pid).await?;
            resolve_overlay_track(&proj, &track_id)?;
            let asset_id = args
                .get("asset_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let mut props = match args.get("props") {
                None | Some(Value::Null) => json!({}),
                Some(v @ Value::Object(_)) => v.clone(),
                Some(_) => {
                    return Err(AgentError::ToolError(
                        "invalid argument 'props': expected JSON object".to_string(),
                    ));
                }
            };
            let mut inline_html = extract_inline_html(&args);

            if let Some(ref aid) = asset_id {
                let assets = backend.list_assets().await?;
                let found = assets.into_iter().find(|a| a.id == *aid).ok_or_else(|| {
                    AgentError::ToolError(format!("unknown GFX asset_id '{aid}'"))
                })?;
                if inline_html.is_none() {
                    inline_html = Some(found.html_source);
                }
                props = deep_merge_json(&found.default_props, &props);
            }

            let Some(ref html) = inline_html else {
                return Err(AgentError::ToolError(
                    "gfx.place requires either a valid asset_id or non-empty inline_html"
                        .to_string(),
                ));
            };
            let lint_advisory_warnings = validate_gfx_html_for_tool(html)?;
            let motion_assertions = parse_motion_assertions(&args)?.unwrap_or_default();

            let (res, updated_project) = backend
                .apply_op(
                    pid,
                    TimelineCommand::PlaceGfx {
                        track_id,
                        clip_id: clip_id.clone(),
                        label,
                        start_sec,
                        duration_sec,
                        gfx: GfxInstance {
                            asset_id,
                            props,
                            inline_html,
                            motion_assertions,
                        },
                    },
                    meta.clone(),
                )
                .await?;
            Ok(finalize_gfx_tool_with_preflight(
                backend,
                pid,
                &updated_project,
                &clip_id,
                &meta,
                res,
                &lint_advisory_warnings,
            )
            .await)
        }
        "audio.set_mix" => {
            let pid = req_str(&args, "project_id")?;
            let track_id = req_str(&args, "track_id")?.to_string();
            let clip_id = req_str(&args, "clip_id")?.to_string();
            let proj = backend.get_project(pid).await?;
            let existing = proj
                .tracks
                .iter()
                .find(|t| t.id == track_id)
                .and_then(|t| t.clips.iter().find(|c| c.id == clip_id))
                .map(|c| c.audio.clone())
                .unwrap_or_default();
            let audio = AudioSettings {
                gain_db: args
                    .get("gain_db")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(existing.gain_db),
                ducking_enabled: args
                    .get("ducking_enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(existing.ducking_enabled),
                duck_target_db: args
                    .get("duck_target_db")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(existing.duck_target_db),
                fade_in_sec: args
                    .get("fade_in_sec")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(existing.fade_in_sec),
                fade_out_sec: args
                    .get("fade_out_sec")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(existing.fade_out_sec),
                carve_against_voice: args
                    .get("carve_against_voice")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(existing.carve_against_voice),
                highpass_hz: match args.get("highpass_hz") {
                    Some(v) if v.is_null() => None,
                    Some(v) => v.as_f64(),
                    None => existing.highpass_hz,
                },
                presence_db: match args.get("presence_db") {
                    Some(v) if v.is_null() => None,
                    Some(v) => v.as_f64(),
                    None => existing.presence_db,
                },
                compress: args
                    .get("compress")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(existing.compress),
            };
            if !audio.gain_db.is_finite()
                || !audio.duck_target_db.is_finite()
                || !audio.fade_in_sec.is_finite()
                || !audio.fade_out_sec.is_finite()
                || audio.fade_in_sec < 0.0
                || audio.fade_out_sec < 0.0
            {
                return Err(AgentError::ToolError(
                    "audio.set_mix requires finite values with fade_in_sec >= 0 and fade_out_sec >= 0"
                        .to_string(),
                ));
            }
            let (res, _) = backend
                .apply_op(
                    pid,
                    TimelineCommand::SetAudioSettings {
                        track_id,
                        clip_id,
                        audio,
                    },
                    meta,
                )
                .await?;
            Ok(ToolOutput {
                text: res.summary.clone(),
                structured: serde_json::to_value(&res).unwrap_or_default(),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "audio.normalize_lufs" => {
            let pid = req_str(&args, "project_id")?;
            let target = args
                .get("target_lufs")
                .and_then(|v| v.as_f64())
                .filter(|v| v.is_finite())
                .unwrap_or(-14.0)
                .clamp(-70.0, -5.0);
            let proj = backend.get_project(pid).await?;
            let mut batch_cmds: Vec<TimelineCommand> = Vec::new();
            for tid in ["a1", "v1"] {
                if let Some(track) = proj.tracks.iter().find(|t| t.id == tid && !t.muted) {
                    for clip in &track.clips {
                        if clip.audio.gain_db <= -90.0 {
                            continue;
                        }
                        if let ClipKind::Media { media_id, .. } = &clip.payload
                            && let Some(asset) = proj.media_pool.iter().find(|m| m.id == *media_id)
                            && let Some(measured) = asset.intelligence.integrated_lufs
                        {
                            let delta = (target - measured).clamp(-12.0, 12.0);
                            let mut next_audio = clip.audio.clone();
                            next_audio.gain_db = (delta * 100.0).round() / 100.0;
                            batch_cmds.push(TimelineCommand::SetAudioSettings {
                                track_id: tid.to_string(),
                                clip_id: clip.id.clone(),
                                audio: next_audio,
                            });
                        }
                    }
                }
            }
            let updated = batch_cmds.len();
            if !batch_cmds.is_empty() {
                for chunk in batch_cmds.chunks(256) {
                    backend
                        .apply_op(
                            pid,
                            TimelineCommand::Batch {
                                commands: chunk.to_vec(),
                                summary: Some(format!(
                                    "Normalized {updated} speech clip(s) toward {target:.1} LUFS"
                                )),
                            },
                            meta.clone(),
                        )
                        .await?;
                }
            }
            Ok(ToolOutput {
                text: format!("Normalized {updated} speech clip(s) toward {target:.1} LUFS"),
                structured: json!({ "normalized_clips": updated, "target_lufs": target }),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "audio.enable_ducking" => {
            let pid = req_str(&args, "project_id")?;
            let duck_target_db = args
                .get("duck_target_db")
                .and_then(|v| v.as_f64())
                .unwrap_or(-18.0);
            let proj = backend.get_project(pid).await?;
            let mut batch_cmds: Vec<TimelineCommand> = Vec::new();
            if let Some(a2) = proj.tracks.iter().find(|t| t.id == "a2") {
                for clip in &a2.clips {
                    let mut next = clip.audio.clone();
                    next.ducking_enabled = true;
                    next.duck_target_db = duck_target_db;
                    batch_cmds.push(TimelineCommand::SetAudioSettings {
                        track_id: "a2".to_string(),
                        clip_id: clip.id.clone(),
                        audio: next,
                    });
                }
            }
            let updated = batch_cmds.len();
            if !batch_cmds.is_empty() {
                for chunk in batch_cmds.chunks(256) {
                    backend
                        .apply_op(
                            pid,
                            TimelineCommand::Batch {
                                commands: chunk.to_vec(),
                                summary: Some(format!(
                                    "Enabled {duck_target_db:.1} dB ducking on {updated} A2 clip(s)"
                                )),
                            },
                            meta.clone(),
                        )
                        .await?;
                }
            }
            Ok(ToolOutput {
                text: format!("Enabled {duck_target_db:.1} dB ducking on {updated} A2 clip(s)"),
                structured: json!({ "updated_clips": updated, "duck_target_db": duck_target_db }),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "brand.list_playbooks" => {
            let brands = backend.list_brands().await?;
            Ok(ToolOutput {
                text: format!("Found {} brand playbook(s)", brands.len()),
                structured: json!({ "brands": brands }),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "brand.get_playbook" => {
            let bid = req_str(&args, "brand_id")?;
            let brand = backend.get_brand(bid).await?;
            Ok(ToolOutput {
                text: format!("Brand Playbook '{}'", brand.name),
                structured: serde_json::to_value(&brand).unwrap_or_default(),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "preview.seek" => {
            let pid = req_str(&args, "project_id")?;
            let time_sec = req_f64(&args, "time_sec")?.max(0.0);
            backend
                .emit_playhead_seek(pid, time_sec, &meta.agent_id, meta.role)
                .await?;
            Ok(ToolOutput {
                text: format!("Seeked preview playhead to {time_sec:.2}s"),
                structured: json!({ "time_sec": time_sec }),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        "preview.capture_frame" => {
            let pid = req_str(&args, "project_id")?;
            let time_sec = req_f64(&args, "time_sec")?.max(0.0);
            let captured = backend.capture_preview_frame(pid, time_sec).await?;
            Ok(ToolOutput {
                text: format!(
                    "Captured preview frame at {:.2}s ({}x{}): {}",
                    captured.time_sec, captured.width, captured.height, captured.note
                ),
                structured: json!({
                    "time_sec": captured.time_sec,
                    "width": captured.width,
                    "height": captured.height,
                    "note": captured.note,
                }),
                image_png_base64: Some(captured.png_base64),
                images_png_base64: Vec::new(),
            })
        }
        "preview.capture_review_sheets" => {
            let pid = req_str(&args, "project_id")?;
            let proj = backend.get_project(pid).await?;
            let modes: Vec<String> = args
                .get("modes")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .filter(|v: &Vec<String>| !v.is_empty())
                .unwrap_or_else(|| {
                    vec![
                        "cut_seams".to_string(),
                        "beats".to_string(),
                        "phone_360".to_string(),
                    ]
                });
            let max_seams = args
                .get("max_seams")
                .and_then(|v| v.as_u64())
                .map(|v| (v as usize).clamp(1, 12))
                .unwrap_or(6);
            let max_beats = args
                .get("max_beats")
                .and_then(|v| v.as_u64())
                .map(|v| (v as usize).clamp(1, 16))
                .unwrap_or(8);
            let include_hook = args
                .get("include_hook")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            struct PlannedReviewMode {
                mode_str: String,
                mode: solaris_media_engine::ReviewSheetMode,
                timestamps: Vec<(f64, String)>,
            }
            let mut planned_modes: Vec<PlannedReviewMode> = Vec::with_capacity(modes.len());
            let mut all_timestamps: Vec<f64> = Vec::new();

            for mode_str in &modes {
                let (mode, mut timestamps): (
                    solaris_media_engine::ReviewSheetMode,
                    Vec<(f64, String)>,
                ) = match mode_str.as_str() {
                    "cut_seams" => {
                        let ts =
                            solaris_media_engine::collect_cut_seam_timestamps(&proj, max_seams);
                        (solaris_media_engine::ReviewSheetMode::CutSeams, ts)
                    }
                    "beats" => {
                        let ts = solaris_media_engine::collect_beat_timestamps(&proj, max_beats);
                        (solaris_media_engine::ReviewSheetMode::Beats, ts)
                    }
                    "phone_360" => {
                        let ts =
                            solaris_media_engine::collect_phone_360_timestamps(&proj, max_beats);
                        (solaris_media_engine::ReviewSheetMode::Phone360, ts)
                    }
                    other => {
                        return Err(AgentError::ToolError(format!(
                            "unknown review sheet mode '{other}'"
                        )));
                    }
                };
                if include_hook
                    && matches!(
                        mode,
                        solaris_media_engine::ReviewSheetMode::Beats
                            | solaris_media_engine::ReviewSheetMode::Phone360
                    )
                {
                    let dur = proj.duration_sec();
                    if dur.is_finite() && dur > 0.05 {
                        let hook_t = 0.5_f64.min((dur - 0.02).max(0.0));
                        let already_present =
                            timestamps.iter().any(|(t, _)| (*t - hook_t).abs() <= 0.15);
                        if !already_present {
                            timestamps.insert(0, (hook_t, format!("hook ({hook_t:.2}s)")));
                            timestamps.truncate(solaris_media_engine::REVIEW_SHEET_PAGE_SIZE);
                        }
                    }
                }
                for &(t, _) in &timestamps {
                    all_timestamps.push(t);
                }
                planned_modes.push(PlannedReviewMode {
                    mode_str: mode_str.clone(),
                    mode,
                    timestamps,
                });
            }

            let captured_results = if all_timestamps.is_empty() {
                Vec::new()
            } else {
                backend.capture_preview_frames(pid, all_timestamps).await?
            };
            let mut results_iter = captured_results.into_iter();

            let mut images_b64: Vec<String> = Vec::new();
            let mut sheets_meta: Vec<Value> = Vec::new();

            for PlannedReviewMode {
                mode_str,
                mode,
                timestamps,
            } in planned_modes
            {
                let mut tiles: Vec<solaris_media_engine::ReviewSheetTile> =
                    Vec::with_capacity(timestamps.len());
                for (t, label) in timestamps {
                    let captured = results_iter.next().ok_or_else(|| {
                        AgentError::Backend(format!(
                            "batch preview capture returned fewer frames than requested (missing {t:.2}s)"
                        ))
                    })??;
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(&captured.png_base64)
                        .ok();
                    tiles.push(solaris_media_engine::ReviewSheetTile {
                        label,
                        time_sec: t,
                        png_bytes: bytes,
                    });
                }
                if !tiles.is_empty() {
                    let tile_count = tiles.len();
                    let cfg = solaris_media_engine::ReviewSheetConfig::for_mode(
                        mode,
                        tile_count,
                        proj.canvas.width,
                        proj.canvas.height,
                    );
                    let (b64, w, h) = tokio::task::spawn_blocking(move || {
                        let (png_bytes, w, h) = solaris_media_engine::compose_review_sheet_png(
                            &tiles, &cfg,
                        )
                        .map_err(|e| {
                            AgentError::ToolError(format!("review sheet compose failed: {e}"))
                        })?;
                        let b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
                        Ok::<_, AgentError>((b64, w, h))
                    })
                    .await
                    .map_err(|e| {
                        AgentError::ToolError(format!("review sheet compose task failed: {e}"))
                    })??;
                    images_b64.push(b64);
                    sheets_meta.push(json!({
                        "mode": mode_str,
                        "tile_count": tile_count,
                        "width": w,
                        "height": h,
                    }));
                }
            }

            Ok(ToolOutput {
                text: format!("Generated {} review sheet(s)", sheets_meta.len()),
                structured: json!({ "sheets": sheets_meta }),
                image_png_base64: images_b64.first().cloned(),
                images_png_base64: images_b64,
            })
        }
        "preview.compare_reference" => {
            const REF_ACCESS_DENIED_ERR: &str = "reference_path is not accessible or not permitted (must be a readable file in the project media pool, brand reference media, or workspace media/exports directories)";
            let pid = req_str(&args, "project_id")?;
            let time_sec = req_f64(&args, "time_sec")?.max(0.0);
            let raw_ref = req_str(&args, "reference_path")?;
            let ref_time_sec = args
                .get("reference_time_sec")
                .and_then(|v| v.as_f64())
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or(time_sec);

            let proj = backend.get_project(pid).await?;
            let canonical_ref = backend
                .resolve_readable_path(raw_ref)
                .await
                .map_err(|_| AgentError::ToolError(REF_ACCESS_DENIED_ERR.to_string()))?;

            // Confinement: check workspace media/exports dirs first, then project media pool and brand reference_media
            // without triggering remote S3 downloads or cache evictions.
            let allowed_dirs = backend.allowed_reference_dirs();
            let in_allowed_dirs = if allowed_dirs.is_empty() {
                false
            } else {
                let canonical_ref_clone = canonical_ref.clone();
                tokio::task::spawn_blocking(move || {
                    allowed_dirs.iter().any(|dir| {
                        std::fs::canonicalize(dir)
                            .map(|canon_dir| canonical_ref_clone.starts_with(&canon_dir))
                            .unwrap_or(false)
                    })
                })
                .await
                .map_err(|e| {
                    AgentError::ToolError(format!("allowed reference dir check task failed: {e}"))
                })?
            };
            let mut in_media_pool = false;
            if !in_allowed_dirs {
                for m in &proj.media_pool {
                    if let Ok(p) = backend.resolve_existing_readable_path(&m.path).await
                        && p == canonical_ref
                    {
                        in_media_pool = true;
                        break;
                    }
                }
            }
            let mut in_brand_refs = false;
            if !in_allowed_dirs
                && !in_media_pool
                && let Ok(brand) = backend.get_brand(&proj.brand_playbook_id).await
            {
                for r in &brand.reference_media {
                    if let Ok(p) = backend.resolve_existing_readable_path(&r.path).await
                        && p == canonical_ref
                    {
                        in_brand_refs = true;
                        break;
                    }
                }
            }
            if !in_allowed_dirs && !in_media_pool && !in_brand_refs {
                return Err(AgentError::ToolError(REF_ACCESS_DENIED_ERR.to_string()));
            }

            let captured = backend.capture_preview_frame(pid, time_sec).await?;

            enum ReferenceCompareOutcome {
                Metrics(solaris_media_engine::FrameDiffMetrics),
                ToolchainUnavailable(String),
            }

            let captured_b64 = captured.png_base64.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                let proj_png_bytes = base64::engine::general_purpose::STANDARD
                    .decode(&captured_b64)
                    .map_err(|e| {
                        AgentError::ToolError(format!("failed to decode captured frame: {e}"))
                    })?;
                let (proj_w, proj_h, proj_rgba) =
                    solaris_media_engine::decode_png_rgba(&proj_png_bytes).map_err(|e| {
                        AgentError::ToolError(format!("failed to decode captured PNG: {e}"))
                    })?;

                let is_png = canonical_ref
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("png"));

                let (ref_w, ref_h, ref_rgba) = if is_png {
                    let bytes = std::fs::read(&canonical_ref).map_err(|e| {
                        AgentError::ToolError(format!("failed to read reference PNG: {e}"))
                    })?;
                    solaris_media_engine::decode_png_rgba(&bytes).map_err(|e| {
                        AgentError::ToolError(format!("failed to decode reference PNG: {e}"))
                    })?
                } else {
                    let toolchain = solaris_media_engine::MediaToolchain::from_env();
                    let tmp_png = std::env::temp_dir()
                        .join(format!("solaris_ref_frame_{}.png", uuid::Uuid::new_v4()));
                    match solaris_media_engine::capture_frame_png(
                        &toolchain,
                        &canonical_ref,
                        ref_time_sec,
                        &tmp_png,
                        Some(proj_w),
                    ) {
                        Ok(out_path) => {
                            let read_res = std::fs::read(&out_path);
                            let _ = std::fs::remove_file(&out_path);
                            let bytes = read_res.map_err(|e| {
                                AgentError::ToolError(format!(
                                    "failed to read reference frame: {e}"
                                ))
                            })?;
                            solaris_media_engine::decode_png_rgba(&bytes).map_err(|e| {
                                AgentError::ToolError(format!(
                                    "failed to decode reference frame PNG: {e}"
                                ))
                            })?
                        }
                        Err(solaris_media_engine::MediaError::ToolchainUnavailable(msg)) => {
                            return Ok(ReferenceCompareOutcome::ToolchainUnavailable(msg));
                        }
                        Err(e) => {
                            return Err(AgentError::ToolError(format!(
                                "failed to capture reference frame: {e}"
                            )));
                        }
                    }
                };

                let resized_ref;
                let ref_slice = if ref_w == proj_w && ref_h == proj_h {
                    &ref_rgba
                } else {
                    resized_ref = solaris_media_engine::frames::resize_rgba_area_bilinear(
                        &ref_rgba, ref_w, ref_h, proj_w, proj_h,
                    );
                    &resized_ref
                };
                let metrics = solaris_media_engine::compare_rgba_frames(
                    &proj_rgba, ref_slice, proj_w, proj_h,
                );
                Ok::<_, AgentError>(ReferenceCompareOutcome::Metrics(metrics))
            })
            .await
            .map_err(|e| {
                AgentError::ToolError(format!("reference comparison task failed: {e}"))
            })??;

            match outcome {
                ReferenceCompareOutcome::ToolchainUnavailable(msg) => Ok(ToolOutput {
                    text: format!("Reference comparison unavailable: {msg}"),
                    structured: json!({
                        "available": false,
                        "reason": msg,
                        "time_sec": time_sec,
                        "reference_time_sec": ref_time_sec,
                        "reference_path": raw_ref,
                    }),
                    image_png_base64: Some(captured.png_base64),
                    images_png_base64: Vec::new(),
                }),
                ReferenceCompareOutcome::Metrics(metrics) => Ok(ToolOutput {
                    text: format!(
                        "Reference diff at {time_sec:.2}s: SSIM={:.4}, PSNR={:.2} dB, MAD={:.4}",
                        metrics.ssim, metrics.psnr_db, metrics.mean_abs_diff
                    ),
                    structured: json!({
                        "available": true,
                        "time_sec": time_sec,
                        "reference_time_sec": ref_time_sec,
                        "reference_path": raw_ref,
                        "ssim": metrics.ssim,
                        "psnr_db": metrics.psnr_db,
                        "mean_abs_diff": metrics.mean_abs_diff,
                        "width": metrics.width,
                        "height": metrics.height,
                    }),
                    image_png_base64: Some(captured.png_base64),
                    images_png_base64: Vec::new(),
                }),
            }
        }
        "render.export" => {
            let pid = req_str(&args, "project_id")?;
            let format: ExportFormat =
                parse_optional_enum(&args, "format")?.unwrap_or(ExportFormat::Mp4);
            let quality: ExportQuality =
                parse_optional_enum(&args, "quality")?.unwrap_or(ExportQuality::Standard);
            let target_lufs = args
                .get("target_lufs")
                .and_then(|v| v.as_f64())
                .filter(|v| v.is_finite())
                .unwrap_or(-14.0)
                .clamp(-70.0, -5.0);
            let output_name = args
                .get("output_name")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let job = backend
                .start_export(
                    pid,
                    ExportRequest {
                        format,
                        quality,
                        target_lufs,
                        output_name,
                    },
                )
                .await?;
            Ok(ToolOutput {
                text: format!("Started export job {} ({:?})", job.id, job.state),
                structured: serde_json::to_value(&job).unwrap_or_default(),
                image_png_base64: None,
                images_png_base64: Vec::new(),
            })
        }
        other => Err(AgentError::ToolError(format!("unknown tool '{other}'"))),
    }
}

fn validate_gfx_html_for_tool(html: &str) -> Result<Vec<String>, AgentError> {
    let lint = lint_gfx_html(html);
    if !lint.valid || lint.descendant_svg_trap {
        let mut reasons = lint.errors;
        if lint.descendant_svg_trap {
            reasons.extend(
                lint.warnings
                    .into_iter()
                    .filter(|w| w.contains("Descendant CSS selector")),
            );
        }
        return Err(AgentError::ToolError(format!(
            "GFX HTML failed lint: {}",
            reasons.join("; ")
        )));
    }
    Ok(lint
        .warnings
        .into_iter()
        .filter(|w| !w.contains("Brand Playbook CSS variables"))
        .collect())
}

fn format_gfx_tool_summary(summary: &str, warnings: &[String]) -> String {
    if warnings.is_empty() {
        summary.to_string()
    } else {
        format!("{summary} (lint warnings: {})", warnings.join("; "))
    }
}

async fn finalize_gfx_tool_with_preflight(
    backend: &dyn SolarisBackend,
    project_id: &str,
    updated_project: &Project,
    clip_id: &str,
    meta: &CommandMeta,
    res: solaris_core_ir::OpResult,
    lint_advisory_warnings: &[String],
) -> ToolOutput {
    let mut text = format_gfx_tool_summary(&res.summary, lint_advisory_warnings);
    let mut structured = serde_json::to_value(&res).unwrap_or_default();

    if meta.role == AgentRole::Gfx
        && let Some(clip) = updated_project
            .tracks
            .iter()
            .filter(|t| matches!(t.kind, TrackKind::Gfx | TrackKind::Text))
            .flat_map(|t| t.clips.iter())
            .find(|c| c.id == clip_id && matches!(c.payload, ClipKind::Gfx { .. }))
    {
        let anchor = format!("timeline.clip.{clip_id}");
        let short_lbl: String = clip.label.chars().take(18).collect();
        let _ = backend
            .emit_cursor_pulse(
                project_id,
                "inspector-01",
                AgentRole::Inspector,
                &anchor,
                &format!("watching {short_lbl}"),
            )
            .await;

        if let Ok(Some(audit)) = backend.audit_gfx_clip_via_chromium(project_id, clip).await {
            let defects: Vec<Value> = audit
                .report
                .findings
                .iter()
                .filter(|f| {
                    matches!(
                        f.severity,
                        solaris_core_ir::QaSeverity::Issue | solaris_core_ir::QaSeverity::Warning
                    )
                })
                .map(|f| {
                    json!({
                        "code": f.code,
                        "severity": f.severity,
                        "selector": f.selector,
                        "message": f.message,
                        "fix_hint": f.fix_hint,
                        "suggested_color": f.suggested_color,
                        "measured_ratio": f.measured_ratio,
                    })
                })
                .collect();
            let passed = defects.is_empty();
            let pulse_label = if passed {
                format!("{short_lbl} preflight ok")
            } else {
                format!("{short_lbl}: {} defect(s)", defects.len())
            };
            let _ = backend
                .emit_cursor_pulse(
                    project_id,
                    "inspector-01",
                    AgentRole::Inspector,
                    &anchor,
                    &pulse_label,
                )
                .await;

            if !passed {
                let preview_msgs: Vec<String> = audit
                    .report
                    .findings
                    .iter()
                    .filter(|f| {
                        matches!(
                            f.severity,
                            solaris_core_ir::QaSeverity::Issue
                                | solaris_core_ir::QaSeverity::Warning
                        )
                    })
                    .take(5)
                    .map(|f| format!("[{}] {} (Fix: {})", f.code, f.message, f.fix_hint))
                    .collect();
                text.push_str(&format!(
                    " | Inspector CDP preflight detected {} defect(s): {}. Call gfx_update_clip to fix them before finishing.",
                    defects.len(),
                    preview_msgs.join("; ")
                ));
            }
            if let Some(obj) = structured.as_object_mut() {
                obj.insert("preflight_passed".to_string(), json!(passed));
                obj.insert("preflight_findings".to_string(), Value::Array(defects));
            }
        }
    }

    ToolOutput {
        text,
        structured,
        image_png_base64: None,
        images_png_base64: Vec::new(),
    }
}

fn parse_motion_assertions(args: &Value) -> Result<Option<Vec<MotionAssertion>>, AgentError> {
    match args.get("motion_assertions") {
        None | Some(Value::Null) => Ok(None),
        Some(v @ Value::Array(_)) => serde_json::from_value::<Vec<MotionAssertion>>(v.clone())
            .map(Some)
            .map_err(|e| {
                AgentError::ToolError(format!("invalid argument 'motion_assertions': {e}"))
            }),
        Some(_) => Err(AgentError::ToolError(
            "invalid argument 'motion_assertions': expected JSON array".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{BoxFuture, CapturedFrame, KeyframeResult};
    use solaris_core_ir::{
        AgentRole, ExportJobStatus, ExportRequest, MediaIntelligenceManifest, OpResult,
        ProjectEngine,
    };
    use tokio::sync::RwLock;

    struct ExecMockBackend {
        engine: RwLock<ProjectEngine>,
        keyframes: Vec<KeyframeResult>,
        assets: Vec<SavedCodeAsset>,
    }

    impl SolarisBackend for ExecMockBackend {
        fn list_projects(&self) -> BoxFuture<'_, Result<Vec<Value>, AgentError>> {
            Box::pin(async { Ok(vec![]) })
        }
        fn create_project(
            &self,
            _name: String,
            _aspect: Option<AspectPreset>,
            _brand: Option<String>,
            _prompt: Option<String>,
            _template: Option<String>,
        ) -> BoxFuture<'_, Result<Project, AgentError>> {
            Box::pin(async { Err(AgentError::Backend("unused".into())) })
        }
        fn get_project(&self, _id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
            Box::pin(async { Ok(self.engine.read().await.project().clone()) })
        }
        fn apply_op(
            &self,
            _id: &str,
            cmd: TimelineCommand,
            meta: CommandMeta,
        ) -> BoxFuture<'_, Result<(OpResult, Project), AgentError>> {
            Box::pin(async move {
                let mut g = self.engine.write().await;
                let (res, _) = g
                    .apply(cmd, meta)
                    .map_err(|e| AgentError::ToolError(e.to_string()))?;
                Ok((res, g.project().clone()))
            })
        }
        fn undo(&self, _id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
            Box::pin(async move {
                let mut g = self.engine.write().await;
                g.undo().map_err(|e| AgentError::ToolError(e.to_string()))?;
                Ok(g.project().clone())
            })
        }
        fn redo(&self, _id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
            Box::pin(async { Err(AgentError::Backend("unused".into())) })
        }
        fn acquire_track_lock(
            &self,
            _pid: &str,
            _tid: &str,
            _aid: &str,
            _role: AgentRole,
        ) -> BoxFuture<'_, Result<(), AgentError>> {
            Box::pin(async { Ok(()) })
        }
        fn release_track_lock(
            &self,
            _pid: &str,
            _tid: &str,
            _aid: &str,
        ) -> BoxFuture<'_, Result<(), AgentError>> {
            Box::pin(async { Ok(()) })
        }
        fn import_media_paths(
            &self,
            _pid: &str,
            _paths: Vec<(String, Option<String>)>,
        ) -> BoxFuture<'_, Result<Vec<MediaAsset>, AgentError>> {
            Box::pin(async { Ok(vec![]) })
        }
        fn transcribe_media(
            &self,
            _pid: &str,
            _mid: &str,
            _lang: Option<String>,
        ) -> BoxFuture<'_, Result<Vec<TranscriptWord>, AgentError>> {
            Box::pin(async { Ok(vec![]) })
        }
        fn extract_keyframes(
            &self,
            _pid: &str,
            _mid: &str,
            _ts: Vec<f64>,
        ) -> BoxFuture<'_, Result<Vec<KeyframeResult>, AgentError>> {
            let frames = self.keyframes.clone();
            Box::pin(async move { Ok(frames) })
        }
        fn capture_preview_frame(
            &self,
            _pid: &str,
            ts: f64,
        ) -> BoxFuture<'_, Result<CapturedFrame, AgentError>> {
            Box::pin(async move {
                let png = solaris_media_engine::encode_png_rgba(1, 1, &[42, 128, 200, 255])
                    .map_err(|e| AgentError::Backend(e.to_string()))?;
                Ok(CapturedFrame {
                    time_sec: ts,
                    width: 1,
                    height: 1,
                    png_base64: base64::engine::general_purpose::STANDARD.encode(&png),
                    note: "mock".to_string(),
                })
            })
        }
        fn list_brands(&self) -> BoxFuture<'_, Result<Vec<BrandPlaybook>, AgentError>> {
            Box::pin(async { Ok(vec![BrandPlaybook::solaris_default()]) })
        }
        fn get_brand(&self, _bid: &str) -> BoxFuture<'_, Result<BrandPlaybook, AgentError>> {
            Box::pin(async { Ok(BrandPlaybook::solaris_default()) })
        }
        fn list_assets(&self) -> BoxFuture<'_, Result<Vec<SavedCodeAsset>, AgentError>> {
            let assets = self.assets.clone();
            Box::pin(async move { Ok(assets) })
        }
        fn save_asset(
            &self,
            a: SavedCodeAsset,
        ) -> BoxFuture<'_, Result<SavedCodeAsset, AgentError>> {
            Box::pin(async { Ok(a) })
        }
        fn start_export(
            &self,
            _pid: &str,
            _req: ExportRequest,
        ) -> BoxFuture<'_, Result<ExportJobStatus, AgentError>> {
            Box::pin(async { Err(AgentError::Backend("unused".into())) })
        }
        fn emit_cursor_pulse(
            &self,
            _pid: &str,
            _aid: &str,
            _role: AgentRole,
            _anchor: &str,
            _label: &str,
        ) -> BoxFuture<'_, Result<(), AgentError>> {
            Box::pin(async { Ok(()) })
        }
        fn emit_playhead_seek(
            &self,
            _pid: &str,
            _ts: f64,
            _aid: &str,
            _role: AgentRole,
        ) -> BoxFuture<'_, Result<(), AgentError>> {
            Box::pin(async { Ok(()) })
        }
        fn resolve_readable_path(
            &self,
            raw_path: &str,
        ) -> BoxFuture<'_, Result<std::path::PathBuf, AgentError>> {
            let raw = raw_path.to_string();
            Box::pin(async move {
                tokio::task::spawn_blocking(move || {
                    use solaris_media_engine::AssetStorage as _;
                    solaris_media_engine::LocalFsStorage::new(std::env::temp_dir(), false)
                        .resolve_readable_path(&raw)
                        .map_err(|e| AgentError::ToolError(e.to_string()))
                })
                .await
                .map_err(|e| {
                    AgentError::ToolError(format!("resolve_readable_path task failed: {e}"))
                })?
            })
        }
    }

    #[tokio::test]
    async fn project_get_strips_waveform_peaks_and_keyframes_uses_images_vec() {
        let mut proj = Project::new_default("compact_test", AspectPreset::Vertical9x16);
        let pid = proj.id.clone();
        proj.media_pool.push(MediaAsset {
            id: "m1".to_string(),
            name: "talk.mp4".to_string(),
            kind: MediaKind::Video,
            role_hint: "a_roll".to_string(),
            path: "/tmp/talk.mp4".to_string(),
            added_at: proj.created_at,
            intelligence: MediaIntelligenceManifest {
                analyzed: true,
                duration_sec: 4.0,
                waveform_peaks: vec![0.1, 0.5, 0.8, 0.3],
                ..MediaIntelligenceManifest::default()
            },
        });
        let backend = ExecMockBackend {
            engine: RwLock::new(ProjectEngine::new(proj)),
            keyframes: vec![
                KeyframeResult {
                    time_sec: 0.5,
                    png_base64: "AAA".to_string(),
                },
                KeyframeResult {
                    time_sec: 2.0,
                    png_base64: "BBB".to_string(),
                },
            ],
            assets: Vec::new(),
        };

        let p_out = execute_tool(
            &backend,
            "project.get",
            json!({ "project_id": pid }),
            CommandMeta::default(),
        )
        .await
        .unwrap();
        let intel = &p_out.structured["media_pool"][0]["intelligence"];
        assert!(intel.get("waveform_peaks").is_none());
        assert_eq!(intel["waveform_peaks_count"], 4);

        let kf_out = execute_tool(
            &backend,
            "media.extract_keyframes",
            json!({ "project_id": pid, "media_id": "m1" }),
            CommandMeta::default(),
        )
        .await
        .unwrap();
        assert_eq!(kf_out.all_images_base64(), vec!["AAA", "BBB"]);
        assert!(
            kf_out.structured["keyframes"][0]
                .get("png_base64")
                .is_none()
        );
        assert_eq!(kf_out.structured["keyframes"][0]["time_sec"], 0.5);
    }

    #[tokio::test]
    async fn captions_generate_deduplicates_v1_a1_collects_all_assets_and_preserves_on_empty_map() {
        let mut proj = Project::new_default("cap_test", AspectPreset::Vertical9x16);
        let pid = proj.id.clone();
        proj.media_pool.push(MediaAsset {
            id: "m1".to_string(),
            name: "part1.mp4".to_string(),
            kind: MediaKind::Video,
            role_hint: "a_roll".to_string(),
            path: "/tmp/p1.mp4".to_string(),
            added_at: proj.created_at,
            intelligence: MediaIntelligenceManifest {
                analyzed: true,
                duration_sec: 3.0,
                transcript: vec![TranscriptWord {
                    word: "Hello".into(),
                    start_sec: 0.1,
                    end_sec: 0.6,
                }],
                ..MediaIntelligenceManifest::default()
            },
        });
        proj.media_pool.push(MediaAsset {
            id: "m2".to_string(),
            name: "part2.mp4".to_string(),
            kind: MediaKind::Video,
            role_hint: "a_roll".to_string(),
            path: "/tmp/p2.mp4".to_string(),
            added_at: proj.created_at,
            intelligence: MediaIntelligenceManifest {
                analyzed: true,
                duration_sec: 3.0,
                transcript: vec![TranscriptWord {
                    word: "World".into(),
                    start_sec: 0.2,
                    end_sec: 0.8,
                }],
                ..MediaIntelligenceManifest::default()
            },
        });

        let mut engine = ProjectEngine::new(proj);
        let meta = CommandMeta::default();
        // Place m1 identically on BOTH v1 and a1 (must deduplicate!) plus m2 on v1 at 3.0s
        for (tid, cid, mid, start) in [
            ("v1", "c_v1_1", "m1", 0.0),
            ("a1", "c_a1_1", "m1", 0.0),
            ("v1", "c_v1_2", "m2", 3.0),
        ] {
            engine
                .apply(
                    TimelineCommand::PlaceClip {
                        track_id: tid.into(),
                        clip: Clip {
                            id: cid.into(),
                            label: cid.into(),
                            start_sec: start,
                            duration_sec: 2.0,
                            source_in_sec: 0.0,
                            transform: Transform2D::default(),
                            audio: AudioSettings::default(),
                            payload: ClipKind::Media {
                                media_id: mid.into(),
                                ken_burns: false,
                            },
                            transition_in: None,
                            playback_rate: None,
                            speed_ramp: None,
                        },
                    },
                    meta.clone(),
                )
                .unwrap();
        }

        let backend = ExecMockBackend {
            engine: RwLock::new(engine),
            keyframes: Vec::new(),
            assets: Vec::new(),
        };

        let out = execute_tool(
            &backend,
            "captions.generate_from_transcript",
            json!({ "project_id": pid, "words_per_burst": 3 }),
            meta.clone(),
        )
        .await
        .unwrap();
        assert_eq!(out.structured["placed_count"], 2);
        {
            let g = backend.engine.read().await;
            let t1 = g.project().tracks.iter().find(|t| t.id == "t1").unwrap();
            assert_eq!(t1.clips.len(), 2);
            assert_eq!(t1.clips[0].label, "Hello");
            assert_eq!(t1.clips[1].label, "World");
        }

        // Now shift m1 clip's source_in past all words and request captions for m1 only:
        // must fail BEFORE deleting existing T1 captions!
        backend
            .apply_op(
                &pid,
                TimelineCommand::TrimClip {
                    track_id: "v1".into(),
                    clip_id: "c_v1_1".into(),
                    new_start_sec: None,
                    new_duration_sec: None,
                    new_source_in_sec: Some(2.0),
                },
                meta.clone(),
            )
            .await
            .unwrap();
        backend
            .apply_op(
                &pid,
                TimelineCommand::TrimClip {
                    track_id: "a1".into(),
                    clip_id: "c_a1_1".into(),
                    new_start_sec: None,
                    new_duration_sec: None,
                    new_source_in_sec: Some(2.0),
                },
                meta.clone(),
            )
            .await
            .unwrap();
        let err = execute_tool(
            &backend,
            "captions.generate_from_transcript",
            json!({ "project_id": pid, "media_id": "m1" }),
            meta,
        )
        .await;
        assert!(err.is_err());
        let g = backend.engine.read().await;
        let t1 = g.project().tracks.iter().find(|t| t.id == "t1").unwrap();
        assert_eq!(t1.clips.len(), 2, "existing T1 captions must be preserved");
    }

    #[tokio::test]
    async fn captions_place_script_preserves_segment_and_clause_boundaries_without_orphans() {
        let project = Project::new_default("script_caps", AspectPreset::Vertical9x16);
        let pid = project.id.clone();
        let backend = ExecMockBackend {
            engine: RwLock::new(ProjectEngine::new(project)),
            keyframes: Vec::new(),
            assets: Vec::new(),
        };
        let meta = CommandMeta {
            agent_id: "caps-test".into(),
            role: AgentRole::Caps,
            reason: Some("caps-test".into()),
        };

        let out = execute_tool(
            &backend,
            "captions.place_script",
            json!({
                "project_id": pid,
                "words_per_burst": 3,
                "y": 0.24,
                "segments": [
                    { "text": "Skills make agents capable.", "start_sec": 0.0, "duration_sec": 3.0 },
                    { "text": "Not prompts. Reusable abilities.", "start_sec": 3.0, "duration_sec": 3.5 },
                    { "text": "Instructions, tools, examples.", "start_sec": 6.5, "duration_sec": 3.5 }
                ]
            }),
            meta,
        )
        .await
        .unwrap();
        assert_eq!(out.structured["placed_count"], 7);
        assert_eq!(out.structured["truncated_segments"], 0);

        let g = backend.engine.read().await;
        let t1 = g.project().tracks.iter().find(|t| t.id == "t1").unwrap();
        let labels: Vec<&str> = t1.clips.iter().map(|c| c.label.as_str()).collect();
        // 4-word sentence balances 2+2 (no 3+1 orphan), and periods/commas/segments never bleed together
        assert_eq!(
            labels,
            vec![
                "Skills make",
                "agents capable.",
                "Not prompts.",
                "Reusable abilities.",
                "Instructions,",
                "tools,",
                "examples."
            ]
        );
    }

    #[tokio::test]
    async fn captions_place_script_handles_overlaps_dense_words_validation_and_truncation() {
        let project = Project::new_default("script_overlap_test", AspectPreset::Vertical9x16);
        let pid = project.id.clone();
        let backend = ExecMockBackend {
            engine: RwLock::new(ProjectEngine::new(project)),
            keyframes: Vec::new(),
            assets: Vec::new(),
        };
        let meta = CommandMeta {
            agent_id: "caps-test".into(),
            role: AgentRole::Caps,
            reason: Some("caps-test".into()),
        };

        // Overlapping segments + dense 10-word segment in 0.4s must produce non-overlapping clips
        // with every word strictly clamped inside [clip.start_sec, clip.start_sec + clip.duration_sec].
        let out = execute_tool(
            &backend,
            "captions.place_script",
            json!({
                "project_id": pid,
                "words_per_burst": 3,
                "segments": [
                    { "text": "Second overlapping segment here", "start_sec": 1.0, "duration_sec": 2.0 },
                    { "text": "First long segment overlaps second", "start_sec": 0.0, "duration_sec": 3.0 },
                    { "text": "one two three four five six seven eight nine ten", "start_sec": 3.0, "duration_sec": 0.4 }
                ]
            }),
            meta.clone(),
        )
        .await
        .unwrap();
        assert!(out.structured["placed_count"].as_u64().unwrap() >= 5);

        let initial_clip_count = {
            let g = backend.engine.read().await;
            let t1 = g.project().tracks.iter().find(|t| t.id == "t1").unwrap();
            for pair in t1.clips.windows(2) {
                let prev_end = pair[0].start_sec + pair[0].duration_sec;
                assert!(
                    prev_end <= pair[1].start_sec + 1e-6,
                    "T1 clips must not overlap: prev_end={prev_end}, next_start={}",
                    pair[1].start_sec
                );
            }
            for clip in &t1.clips {
                let clip_end = clip.start_sec + clip.duration_sec;
                if let ClipKind::Caption { caption } = &clip.payload {
                    for w in &caption.words {
                        assert!(
                            w.start_sec >= clip.start_sec - 1e-9 && w.end_sec <= clip_end + 1e-9,
                            "word {:?} [{}, {}] escaped clip [{}, {}]",
                            w.text,
                            w.start_sec,
                            w.end_sec,
                            clip.start_sec,
                            clip_end
                        );
                        assert!(w.start_sec <= w.end_sec + 1e-9);
                    }
                }
            }
            t1.clips.len()
        };

        // String "false" for replace_existing must be rejected (and existing T1 clips preserved)
        let bad_replace = execute_tool(
            &backend,
            "captions.place_script",
            json!({
                "project_id": pid,
                "replace_existing": "false",
                "segments": [
                    { "text": "Should fail", "start_sec": 0.0, "duration_sec": 1.0 }
                ]
            }),
            meta.clone(),
        )
        .await;
        assert!(matches!(bad_replace, Err(AgentError::ToolError(_))));
        {
            let g = backend.engine.read().await;
            let t1 = g.project().tracks.iter().find(|t| t.id == "t1").unwrap();
            assert_eq!(t1.clips.len(), initial_clip_count);
        }

        // Invalid segment later in array must fail BEFORE deleting existing T1 clips
        let bad_seg = execute_tool(
            &backend,
            "captions.place_script",
            json!({
                "project_id": pid,
                "replace_existing": true,
                "segments": [
                    { "text": "Valid first", "start_sec": 0.0, "duration_sec": 1.0 },
                    { "text": "Bad second", "start_sec": 1.0, "duration_sec": 0.01 }
                ]
            }),
            meta.clone(),
        )
        .await;
        assert!(matches!(bad_seg, Err(AgentError::ToolError(_))));
        {
            let g = backend.engine.read().await;
            let t1 = g.project().tracks.iter().find(|t| t.id == "t1").unwrap();
            assert_eq!(t1.clips.len(), initial_clip_count);
        }

        // More than 64 segments must report truncated_segments instead of silently dropping
        let many_segments: Vec<Value> = (0..67)
            .map(|i| {
                json!({
                    "text": format!("Beat {i}"),
                    "start_sec": (i as f64) * 0.5,
                    "duration_sec": 0.45,
                })
            })
            .collect();
        let trunc_out = execute_tool(
            &backend,
            "captions.place_script",
            json!({
                "project_id": pid,
                "segments": many_segments,
            }),
            meta,
        )
        .await
        .unwrap();
        assert_eq!(trunc_out.structured["truncated_segments"], 3);
    }

    #[tokio::test]
    async fn gfx_place_treats_null_props_as_empty_object_and_rejects_non_object() {
        let project = Project::new_default("gfx_props_test", AspectPreset::Vertical9x16);
        let pid = project.id.clone();
        let asset = SavedCodeAsset {
            id: "card-1".to_string(),
            name: "Card".to_string(),
            category: "cards".to_string(),
            tags: vec![],
            props_schema: json!({ "type": "object", "properties": {} }),
            default_props: json!({ "headline": "Default Title", "accent": "#F05A00" }),
            html_source:
                r#"<div data-start="0" data-duration="2" style="color:var(--brand-ink)">Card</div>"#
                    .to_string(),
            default_duration_sec: 2.0,
            created_at: project.created_at,
        };
        let backend = ExecMockBackend {
            engine: RwLock::new(ProjectEngine::new(project)),
            keyframes: Vec::new(),
            assets: vec![asset],
        };
        let meta = CommandMeta::default();

        // Explicit `"props": null` must preserve `default_props` rather than replacing with null
        execute_tool(
            &backend,
            "gfx.place",
            json!({
                "project_id": pid,
                "clip_id": "g1-null-props",
                "label": "Null Props Card",
                "start_sec": 0.0,
                "duration_sec": 2.0,
                "asset_id": "card-1",
                "props": null
            }),
            meta.clone(),
        )
        .await
        .unwrap();

        {
            let g = backend.engine.read().await;
            let g1 = g.project().tracks.iter().find(|t| t.id == "g1").unwrap();
            let clip = g1.clips.iter().find(|c| c.id == "g1-null-props").unwrap();
            match &clip.payload {
                ClipKind::Gfx { gfx } => {
                    assert_eq!(gfx.props["headline"], "Default Title");
                    assert_eq!(gfx.props["accent"], "#F05A00");
                }
                other => panic!("expected Gfx clip, got {other:?}"),
            }
        }

        // Alias keys (`html` / `html_source`) are accepted when `inline_html` is omitted
        execute_tool(
            &backend,
            "gfx.place",
            json!({
                "project_id": pid,
                "clip_id": "g1-html-alias",
                "label": "Alias HTML Card",
                "start_sec": 2.0,
                "duration_sec": 2.0,
                "html_source": "<div class=\"clip\" data-start=\"0\" data-duration=\"2\" style=\"color:var(--brand-ink)\">Alias</div>"
            }),
            meta.clone(),
        )
        .await
        .unwrap();

        // Non-object props (string/array) must fail with ToolError
        let err = execute_tool(
            &backend,
            "gfx.place",
            json!({
                "project_id": pid,
                "clip_id": "g1-bad-props",
                "label": "Bad Props Card",
                "start_sec": 4.0,
                "duration_sec": 2.0,
                "asset_id": "card-1",
                "props": "not-an-object"
            }),
            meta,
        )
        .await;
        assert!(matches!(err, Err(AgentError::ToolError(_))));
    }

    #[test]
    fn caption_punctuation_and_tokenization_support_abbreviations_cjk_and_rtl() {
        // Common abbreviations & single-digit ordinals should NOT trigger a clause break
        assert!(!ends_with_clause_punctuation("Dr."));
        assert!(!ends_with_clause_punctuation("Mr."));
        assert!(!ends_with_clause_punctuation("e.g."));
        assert!(!ends_with_clause_punctuation("vs."));
        assert!(!ends_with_clause_punctuation("1."));

        // CJK, RTL, and closing quotes/brackets SHOULD trigger a clause break
        assert!(ends_with_clause_punctuation("完成。"));
        assert!(ends_with_clause_punctuation("「太棒了！」"));
        assert!(ends_with_clause_punctuation("（第一步，）"));
        assert!(ends_with_clause_punctuation("مرحبا،"));
        assert!(ends_with_clause_punctuation("كيف؟"));
        assert!(ends_with_clause_punctuation("done!»"));

        // Whitespace-free CJK strings > 6 chars split into safe-zone-friendly chunks
        let cjk_tokens = tokenize_caption_text("这是一个没有空格的长中文句子，用来测试自动分段。");
        assert!(cjk_tokens.len() >= 5, "got {:?}", cjk_tokens);
        assert!(cjk_tokens.iter().all(|t| t.chars().count() <= 6));
        assert!(cjk_tokens.iter().any(|t| t.ends_with('，')));
        assert!(cjk_tokens.last().unwrap().ends_with('。'));

        // Abbreviation stays attached to the following word in the same burst
        let words: Vec<TranscriptWord> = ["Dr.", "Smith", "explained", "e.g.", "fast", "cuts."]
            .iter()
            .enumerate()
            .map(|(i, w)| TranscriptWord {
                word: (*w).to_string(),
                start_sec: i as f64 * 0.4,
                end_sec: (i as f64 + 0.9) * 0.4,
            })
            .collect();
        let bursts = split_caption_bursts(&words, 3, 0.6);
        let texts: Vec<String> = bursts
            .iter()
            .map(|b| {
                b.iter()
                    .map(|w| w.word.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();
        assert_eq!(texts, vec!["Dr. Smith explained", "e.g. fast cuts."]);
    }

    fn caption_test_clip(start_sec: f64, duration_sec: f64) -> Clip {
        Clip {
            id: "cap-test".to_string(),
            label: "Caption".to_string(),
            start_sec,
            duration_sec,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Caption {
                caption: CaptionBlock {
                    words: Vec::new(),
                    preset: CaptionPreset::Minimal,
                    font_family: "Sora".to_string(),
                    highlight_color: "#F7B733".to_string(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        }
    }

    #[test]
    fn retime_caption_words_keeps_transcript_timing_when_word_count_matches() {
        let original = vec![
            CaptionWord {
                text: "hello".to_string(),
                start_sec: 0.5,
                end_sec: 1.0,
            },
            CaptionWord {
                text: "world".to_string(),
                start_sec: 1.0,
                end_sec: 1.8,
            },
        ];
        let words = retime_caption_words(&original, "hi there", &caption_test_clip(0.5, 2.0));
        assert_eq!(words[0].text, "hi");
        assert_eq!((words[0].start_sec, words[0].end_sec), (0.5, 1.0));
        assert_eq!(words[1].text, "there");
        assert_eq!((words[1].start_sec, words[1].end_sec), (1.0, 1.8));
    }

    #[test]
    fn retime_caption_words_spreads_changed_word_count_across_spoken_span() {
        let original = vec![
            CaptionWord {
                text: "a".to_string(),
                start_sec: 2.0,
                end_sec: 3.0,
            },
            CaptionWord {
                text: "b".to_string(),
                start_sec: 3.0,
                end_sec: 4.0,
            },
        ];
        let words = retime_caption_words(
            &original,
            "one two three four",
            &caption_test_clip(2.0, 2.0),
        );
        assert_eq!(words.len(), 4);
        assert!((words[0].start_sec - 2.0).abs() < 1e-9);
        assert!((words[3].end_sec - 4.0).abs() < 1e-9);
    }

    #[test]
    fn retime_caption_words_never_drops_words_from_long_text() {
        let text = (0..80)
            .map(|i| format!("w{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        let words = retime_caption_words(&[], &text, &caption_test_clip(0.0, 10.0));
        assert_eq!(words.len(), 80);
        assert_eq!(words.last().unwrap().text, "w79");
    }

    #[tokio::test]
    async fn gfx_update_clip_updates_in_place_keeps_transform_deep_merges_lints_and_is_one_undo() {
        let project = Project::new_default("gfx_update_test", AspectPreset::Vertical9x16);
        let pid = project.id.clone();
        let mut engine = ProjectEngine::new(project);
        let meta = CommandMeta::default();
        let original_html =
            r#"<div class="clip" data-start="0" data-duration="3.0">{{title}}</div>"#;
        engine
            .apply(
                TimelineCommand::PlaceGfx {
                    track_id: "g1".into(),
                    clip_id: "gfx-1".into(),
                    label: "Hero Card".into(),
                    start_sec: 1.0,
                    duration_sec: 3.0,
                    gfx: GfxInstance {
                        asset_id: None,
                        props: json!({ "title": "Old", "theme": { "bg": "#080404", "ink": "#F7F5EF" } }),
                        inline_html: Some(original_html.into()),
                        motion_assertions: Vec::new(),
                    },
                },
                meta.clone(),
            )
            .unwrap();
        let custom_transform = Transform2D {
            x: 0.12,
            y: -0.18,
            scale: 1.15,
            rotation_deg: 4.0,
            opacity: 0.9,
            smart_reframe: None,
        };
        engine
            .apply(
                TimelineCommand::UpdateClipTransform {
                    track_id: "g1".into(),
                    clip_id: "gfx-1".into(),
                    transform: custom_transform.clone(),
                },
                meta.clone(),
            )
            .unwrap();
        // Also place a non-GFX clip on g1 via PlaceClip? No, place a caption clip on t1 to test unknown id on g1.
        let backend = ExecMockBackend {
            engine: RwLock::new(engine),
            keyframes: Vec::new(),
            assets: Vec::new(),
        };

        // Rejects unknown clip id
        assert!(
            execute_tool(
                &backend,
                "gfx.update_clip",
                json!({ "project_id": pid, "clip_id": "missing", "label": "X" }),
                meta.clone(),
            )
            .await
            .is_err()
        );

        // Rejects unsafe HTML via linter
        assert!(
            execute_tool(
                &backend,
                "gfx.update_clip",
                json!({
                    "project_id": pid,
                    "clip_id": "gfx-1",
                    "inline_html": "<script>fetch('https://evil.example')</script>"
                }),
                meta.clone(),
            )
            .await
            .is_err()
        );

        let rev_before = backend.get_project(&pid).await.unwrap().revision;
        execute_tool(
            &backend,
            "gfx.update_clip",
            json!({
                "project_id": pid,
                "clip_id": "gfx-1",
                "label": "Updated Hero",
                "props": { "theme": { "bg": "#1A0E0E" }, "badge": "NEW" }
            }),
            meta.clone(),
        )
        .await
        .unwrap();

        let after = backend.get_project(&pid).await.unwrap();
        assert_eq!(after.revision, rev_before + 1);
        let g1 = after.tracks.iter().find(|t| t.id == "g1").unwrap();
        assert_eq!(g1.clips.len(), 1);
        let clip = &g1.clips[0];
        assert_eq!(clip.id, "gfx-1");
        assert_eq!(clip.label, "Updated Hero");
        assert!((clip.transform.x - 0.12).abs() < 1e-9);
        assert!((clip.transform.y - -0.18).abs() < 1e-9);
        assert!((clip.transform.scale - 1.15).abs() < 1e-9);
        match &clip.payload {
            ClipKind::Gfx { gfx } => {
                assert_eq!(gfx.props["title"], "Old");
                assert_eq!(gfx.props["theme"]["bg"], "#1A0E0E");
                assert_eq!(gfx.props["theme"]["ink"], "#F7F5EF");
                assert_eq!(gfx.props["badge"], "NEW");
            }
            other => panic!("expected Gfx clip, got {other:?}"),
        }

        // Single undo reverts the entire gfx.update_clip in one step
        let undone = backend.undo(&pid).await.unwrap();
        let g1_undone = undone.tracks.iter().find(|t| t.id == "g1").unwrap();
        assert_eq!(g1_undone.clips[0].label, "Hero Card");
    }

    #[tokio::test]
    async fn captions_update_clip_validates_kind_presets_and_word_timings() {
        let project = Project::new_default("cap_update_test", AspectPreset::Vertical9x16);
        let pid = project.id.clone();
        let mut engine = ProjectEngine::new(project);
        let meta = CommandMeta::default();
        let cap_clip = Clip {
            id: "cap-1".into(),
            label: "Hello world".into(),
            start_sec: 1.0,
            duration_sec: 2.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Caption {
                caption: CaptionBlock {
                    words: vec![
                        CaptionWord {
                            text: "Hello".into(),
                            start_sec: 1.0,
                            end_sec: 1.7,
                        },
                        CaptionWord {
                            text: "world".into(),
                            start_sec: 1.7,
                            end_sec: 2.8,
                        },
                    ],
                    preset: CaptionPreset::Minimal,
                    font_family: "Sora".into(),
                    highlight_color: "#F7B733".into(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        };
        engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "t1".into(),
                    clip: cap_clip,
                },
                meta.clone(),
            )
            .unwrap();
        let backend = ExecMockBackend {
            engine: RwLock::new(engine),
            keyframes: Vec::new(),
            assets: Vec::new(),
        };

        // Rejects unknown / non-caption clip
        assert!(
            execute_tool(
                &backend,
                "captions.update_clip",
                json!({ "project_id": pid, "clip_id": "missing", "preset": "karaoke" }),
                meta.clone(),
            )
            .await
            .is_err()
        );

        // All five presets parse cleanly, and same word count preserves timings
        for (preset, expected) in [
            ("neon_glow", CaptionPreset::NeonGlow),
            ("mono_caps", CaptionPreset::MonoCaps),
            ("karaoke", CaptionPreset::Karaoke),
            ("minimal", CaptionPreset::Minimal),
            ("editorial_serif", CaptionPreset::EditorialSerif),
        ] {
            execute_tool(
                &backend,
                "captions.update_clip",
                json!({
                    "project_id": pid,
                    "clip_id": "cap-1",
                    "preset": preset,
                    "text": "Hi there"
                }),
                meta.clone(),
            )
            .await
            .unwrap();
            let current = backend.get_project(&pid).await.unwrap();
            let t1_cur = current.tracks.iter().find(|t| t.id == "t1").unwrap();
            let ClipKind::Caption { caption } = &t1_cur.clips[0].payload else {
                panic!("expected caption clip");
            };
            assert_eq!(caption.preset, expected);
        }
        let after_same = backend.get_project(&pid).await.unwrap();
        let t1 = after_same.tracks.iter().find(|t| t.id == "t1").unwrap();
        if let ClipKind::Caption { caption } = &t1.clips[0].payload {
            assert_eq!(caption.preset, CaptionPreset::EditorialSerif);
            assert_eq!(caption.font_family, "Instrument Serif");
            assert_eq!(caption.words.len(), 2);
            assert_eq!(
                (caption.words[0].start_sec, caption.words[0].end_sec),
                (1.0, 1.7)
            );
            assert_eq!(
                (caption.words[1].start_sec, caption.words[1].end_sec),
                (1.7, 2.8)
            );
        } else {
            panic!("expected caption clip");
        }

        // Different word count spans the original spoken range [1.0, 2.8]
        execute_tool(
            &backend,
            "captions.update_clip",
            json!({
                "project_id": pid,
                "clip_id": "cap-1",
                "text": "One two three four"
            }),
            meta,
        )
        .await
        .unwrap();
        let after_diff = backend.get_project(&pid).await.unwrap();
        let t1_diff = after_diff.tracks.iter().find(|t| t.id == "t1").unwrap();
        if let ClipKind::Caption { caption } = &t1_diff.clips[0].payload {
            assert_eq!(caption.words.len(), 4);
            assert!((caption.words[0].start_sec - 1.0).abs() < 1e-9);
            assert!((caption.words[3].end_sec - 2.8).abs() < 1e-9);
        } else {
            panic!("expected caption clip");
        }
    }

    #[tokio::test]
    async fn batch_atomicity_through_backend_apply_op_rolls_back_on_error() {
        let project = Project::new_default("batch_atomic_test", AspectPreset::Vertical9x16);
        let pid = project.id.clone();
        let backend = ExecMockBackend {
            engine: RwLock::new(ProjectEngine::new(project)),
            keyframes: Vec::new(),
            assets: Vec::new(),
        };
        let rev_before = backend.get_project(&pid).await.unwrap().revision;
        let err = backend
            .apply_op(
                &pid,
                TimelineCommand::Batch {
                    commands: vec![
                        TimelineCommand::PlaceGfx {
                            track_id: "g1".into(),
                            clip_id: "ok-clip".into(),
                            label: "Valid".into(),
                            start_sec: 0.0,
                            duration_sec: 2.0,
                            gfx: GfxInstance {
                                asset_id: None,
                                props: json!({}),
                                inline_html: Some(
                                    "<div data-start='0' data-duration='2'>Ok</div>".into(),
                                ),
                                motion_assertions: Vec::new(),
                            },
                        },
                        TimelineCommand::DeleteClip {
                            track_id: "g1".into(),
                            clip_id: "does-not-exist".into(),
                        },
                    ],
                    summary: Some("atomic rollback test".into()),
                },
                CommandMeta::default(),
            )
            .await;
        assert!(err.is_err());
        let after = backend.get_project(&pid).await.unwrap();
        assert_eq!(after.revision, rev_before);
        let g1 = after.tracks.iter().find(|t| t.id == "g1").unwrap();
        assert!(
            g1.clips.is_empty(),
            "rolled-back batch must leave g1 untouched"
        );
    }

    #[tokio::test]
    async fn gfx_place_rejects_descendant_svg_trap_and_accepts_direct_child_selector() {
        let project = Project::new_default("gfx_trap_tool_test", AspectPreset::Vertical9x16);
        let pid = project.id.clone();
        let backend = ExecMockBackend {
            engine: RwLock::new(ProjectEngine::new(project)),
            keyframes: Vec::new(),
            assets: Vec::new(),
        };

        let trapped_html = r##"<style>.funnel svg { position: absolute; inset: 0; width: 100%; height: 100%; }</style><div class="clip funnel" data-start="0" data-duration="4" style="color:var(--brand-ink)"><svg viewBox="0 0 100 100"></svg><div class="ic"><svg viewBox="0 0 24 24"></svg></div></div>"##;
        let err = execute_tool(
            &backend,
            "gfx.place",
            json!({
                "project_id": pid,
                "clip_id": "g1-trapped",
                "label": "Trapped",
                "start_sec": 0.0,
                "duration_sec": 4.0,
                "inline_html": trapped_html,
            }),
            CommandMeta::default(),
        )
        .await;
        assert!(err.is_err());

        let scoped_html = r##"<style>.funnel > svg { position: absolute; inset: 0; width: 100%; height: 100%; }</style><div class="clip funnel" data-start="0" data-duration="4" style="color:var(--brand-ink)"><svg viewBox="0 0 100 100"></svg><div class="ic"><svg viewBox="0 0 24 24"></svg></div></div>"##;
        let ok = execute_tool(
            &backend,
            "gfx.place",
            json!({
                "project_id": pid,
                "clip_id": "g1-scoped",
                "label": "Scoped",
                "start_sec": 0.0,
                "duration_sec": 4.0,
                "inline_html": scoped_html,
            }),
            CommandMeta::default(),
        )
        .await;
        assert!(ok.is_ok());
    }

    #[tokio::test]
    async fn timeline_batch_dry_run_validates_without_mutating_live_project() {
        let project = Project::new_default("batch_dry_run_test", AspectPreset::Vertical9x16);
        let pid = project.id.clone();
        let backend = ExecMockBackend {
            engine: RwLock::new(ProjectEngine::new(project)),
            keyframes: Vec::new(),
            assets: Vec::new(),
        };
        let rev_before = backend.get_project(&pid).await.unwrap().revision;

        // Valid dry-run
        let valid_out = execute_tool(
            &backend,
            "timeline.batch",
            json!({
                "project_id": pid,
                "dry_run": true,
                "commands": [
                    {
                        "type": "place_gfx",
                        "track_id": "g1",
                        "clip_id": "g1-sim",
                        "label": "Sim",
                        "start_sec": 0.0,
                        "duration_sec": 3.5,
                        "gfx": {
                            "asset_id": null,
                            "props": {},
                            "inline_html": "<div data-start='0' data-duration='3.5'>Sim</div>"
                        }
                    }
                ]
            }),
            CommandMeta::default(),
        )
        .await
        .unwrap();
        assert_eq!(valid_out.structured["dry_run"], true);
        assert_eq!(valid_out.structured["valid"], true);
        assert_eq!(valid_out.structured["command_count"], 1);
        assert!(
            (valid_out.structured["preview_duration_sec"]
                .as_f64()
                .unwrap()
                - 3.5)
                .abs()
                < 1e-6
        );
        assert!(
            valid_out.structured["errors"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        // Live project must be untouched
        let after_valid = backend.get_project(&pid).await.unwrap();
        assert_eq!(after_valid.revision, rev_before);
        assert!(
            after_valid
                .tracks
                .iter()
                .find(|t| t.id == "g1")
                .unwrap()
                .clips
                .is_empty()
        );

        // Invalid dry-run reports error without mutating
        let invalid_out = execute_tool(
            &backend,
            "timeline.batch",
            json!({
                "project_id": pid,
                "dry_run": true,
                "commands": [
                    {
                        "type": "delete_clip",
                        "track_id": "g1",
                        "clip_id": "does-not-exist"
                    }
                ]
            }),
            CommandMeta::default(),
        )
        .await
        .unwrap();
        assert_eq!(invalid_out.structured["dry_run"], true);
        assert_eq!(invalid_out.structured["valid"], false);
        assert_eq!(
            invalid_out.structured["errors"].as_array().unwrap().len(),
            1
        );
    }

    #[tokio::test]
    async fn timeline_inspect_clip_reports_lock_and_overlaps() {
        let mut project = Project::new_default("inspect_clip_test", AspectPreset::Vertical9x16);
        let pid = project.id.clone();
        let g1 = project.tracks.iter_mut().find(|t| t.id == "g1").unwrap();
        g1.locked = true;
        g1.clips.push(Clip {
            id: "c1".into(),
            label: "Clip 1".into(),
            start_sec: 1.0,
            duration_sec: 3.0,
            source_in_sec: 0.0,
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: None,
                    props: json!({}),
                    inline_html: Some("<div>1</div>".into()),
                    motion_assertions: Vec::new(),
                },
            },
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            transition_in: Some(solaris_core_ir::TransitionSpec {
                kind: solaris_core_ir::TransitionKind::Crossfade,
                duration_sec: 0.5,
            }),
            playback_rate: Some(1.25),
            speed_ramp: None,
        });
        g1.clips.push(Clip {
            id: "c2".into(),
            label: "Clip 2".into(),
            start_sec: 2.5,
            duration_sec: 2.0,
            source_in_sec: 0.0,
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: None,
                    props: json!({}),
                    inline_html: Some("<div>2</div>".into()),
                    motion_assertions: Vec::new(),
                },
            },
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            transition_in: None,
            playback_rate: Some(1.0),
            speed_ramp: None,
        });

        let backend = ExecMockBackend {
            engine: RwLock::new(ProjectEngine::new(project)),
            keyframes: Vec::new(),
            assets: Vec::new(),
        };

        let out = execute_tool(
            &backend,
            "timeline.inspect_clip",
            json!({
                "project_id": pid,
                "track_id": "g1",
                "clip_id": "c1"
            }),
            CommandMeta::default(),
        )
        .await
        .unwrap();

        assert_eq!(out.structured["clip_id"], "c1");
        assert_eq!(out.structured["track_id"], "g1");
        assert_eq!(out.structured["can_edit"], false);
        assert_eq!(out.structured["track_locked"], true);
        assert_eq!(out.structured["has_transition_in"], true);
        assert_eq!(out.structured["playback_rate"], 1.25);
        assert_eq!(out.structured["overlaps"].as_array().unwrap().len(), 1);
        assert_eq!(out.structured["overlaps"][0]["clip_id"], "c2");
    }

    #[tokio::test]
    async fn preview_compare_reference_computes_metrics_for_png_and_enforces_confinement() {
        let mut project = Project::new_default("compare_ref_test", AspectPreset::Vertical9x16);
        let pid = project.id.clone();

        // Create two 1x1 PNGs in temp dir: one registered in project media_pool, one unregistered.
        let ref_path =
            std::env::temp_dir().join(format!("solaris_ref_test_{}.png", uuid::Uuid::new_v4()));
        let outside_path =
            std::env::temp_dir().join(format!("solaris_ref_outside_{}.png", uuid::Uuid::new_v4()));

        project.media_pool.push(MediaAsset {
            id: "m_ref".to_string(),
            name: "ref.png".to_string(),
            path: ref_path.to_string_lossy().to_string(),
            kind: MediaKind::Image,
            role_hint: String::new(),
            added_at: chrono::Utc::now(),
            intelligence: MediaIntelligenceManifest::default(),
        });

        let backend = ExecMockBackend {
            engine: RwLock::new(ProjectEngine::new(project)),
            keyframes: Vec::new(),
            assets: Vec::new(),
        };

        let captured = backend.capture_preview_frame(&pid, 0.5).await.unwrap();
        let png_bytes = base64::engine::general_purpose::STANDARD
            .decode(&captured.png_base64)
            .unwrap();
        std::fs::write(&ref_path, &png_bytes).unwrap();
        std::fs::write(&outside_path, &png_bytes).unwrap();

        let out = execute_tool(
            &backend,
            "preview.compare_reference",
            json!({
                "project_id": pid,
                "time_sec": 0.5,
                "reference_path": ref_path.to_string_lossy(),
            }),
            CommandMeta::default(),
        )
        .await
        .unwrap();

        assert_eq!(out.structured["available"], true);
        assert!((out.structured["ssim"].as_f64().unwrap() - 1.0).abs() < 1e-9);
        assert!(out.structured["psnr_db"].as_f64().unwrap() >= 99.9);
        assert!(out.structured["mean_abs_diff"].as_f64().unwrap().abs() < 1e-12);

        // Unregistered temp_dir file must be rejected by path confinement.
        let rejected = execute_tool(
            &backend,
            "preview.compare_reference",
            json!({
                "project_id": pid,
                "time_sec": 0.5,
                "reference_path": outside_path.to_string_lossy(),
            }),
            CommandMeta::default(),
        )
        .await;
        let _ = std::fs::remove_file(&ref_path);
        let _ = std::fs::remove_file(&outside_path);

        assert!(
            rejected.is_err(),
            "unregistered temp_dir file must be rejected by preview.compare_reference"
        );
    }

    #[tokio::test]
    async fn preview_compare_reference_checks_allowed_dirs_first_and_avoids_fetching() {
        use solaris_core_ir::{BrandReferenceAsset, BrandReferenceKind};
        use std::sync::Mutex;

        struct TrackingBackend {
            inner: ExecMockBackend,
            allowed_dirs: Vec<std::path::PathBuf>,
            brand: BrandPlaybook,
            fetch_calls: Mutex<Vec<String>>,
            existing_calls: Mutex<Vec<String>>,
        }

        impl SolarisBackend for TrackingBackend {
            fn list_projects(&self) -> BoxFuture<'_, Result<Vec<Value>, AgentError>> {
                self.inner.list_projects()
            }
            fn create_project(
                &self,
                name: String,
                aspect: Option<AspectPreset>,
                brand: Option<String>,
                prompt: Option<String>,
                template: Option<String>,
            ) -> BoxFuture<'_, Result<Project, AgentError>> {
                self.inner
                    .create_project(name, aspect, brand, prompt, template)
            }
            fn get_project(&self, pid: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
                self.inner.get_project(pid)
            }
            fn apply_op(
                &self,
                pid: &str,
                cmd: TimelineCommand,
                meta: CommandMeta,
            ) -> BoxFuture<'_, Result<(OpResult, Project), AgentError>> {
                self.inner.apply_op(pid, cmd, meta)
            }
            fn undo(&self, pid: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
                self.inner.undo(pid)
            }
            fn redo(&self, pid: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
                self.inner.redo(pid)
            }
            fn acquire_track_lock(
                &self,
                pid: &str,
                tid: &str,
                aid: &str,
                role: AgentRole,
            ) -> BoxFuture<'_, Result<(), AgentError>> {
                self.inner.acquire_track_lock(pid, tid, aid, role)
            }
            fn release_track_lock(
                &self,
                pid: &str,
                tid: &str,
                aid: &str,
            ) -> BoxFuture<'_, Result<(), AgentError>> {
                self.inner.release_track_lock(pid, tid, aid)
            }
            fn import_media_paths(
                &self,
                pid: &str,
                paths: Vec<(String, Option<String>)>,
            ) -> BoxFuture<'_, Result<Vec<MediaAsset>, AgentError>> {
                self.inner.import_media_paths(pid, paths)
            }
            fn transcribe_media(
                &self,
                pid: &str,
                mid: &str,
                lang: Option<String>,
            ) -> BoxFuture<'_, Result<Vec<TranscriptWord>, AgentError>> {
                self.inner.transcribe_media(pid, mid, lang)
            }
            fn extract_keyframes(
                &self,
                pid: &str,
                mid: &str,
                ts: Vec<f64>,
            ) -> BoxFuture<'_, Result<Vec<KeyframeResult>, AgentError>> {
                self.inner.extract_keyframes(pid, mid, ts)
            }
            fn capture_preview_frame(
                &self,
                pid: &str,
                ts: f64,
            ) -> BoxFuture<'_, Result<CapturedFrame, AgentError>> {
                self.inner.capture_preview_frame(pid, ts)
            }
            fn list_brands(&self) -> BoxFuture<'_, Result<Vec<BrandPlaybook>, AgentError>> {
                let b = self.brand.clone();
                Box::pin(async move { Ok(vec![b]) })
            }
            fn get_brand(&self, _bid: &str) -> BoxFuture<'_, Result<BrandPlaybook, AgentError>> {
                let b = self.brand.clone();
                Box::pin(async move { Ok(b) })
            }
            fn list_assets(&self) -> BoxFuture<'_, Result<Vec<SavedCodeAsset>, AgentError>> {
                self.inner.list_assets()
            }
            fn save_asset(
                &self,
                a: SavedCodeAsset,
            ) -> BoxFuture<'_, Result<SavedCodeAsset, AgentError>> {
                self.inner.save_asset(a)
            }
            fn start_export(
                &self,
                pid: &str,
                req: ExportRequest,
            ) -> BoxFuture<'_, Result<ExportJobStatus, AgentError>> {
                self.inner.start_export(pid, req)
            }
            fn emit_cursor_pulse(
                &self,
                pid: &str,
                aid: &str,
                role: AgentRole,
                anchor: &str,
                label: &str,
            ) -> BoxFuture<'_, Result<(), AgentError>> {
                self.inner.emit_cursor_pulse(pid, aid, role, anchor, label)
            }
            fn emit_playhead_seek(
                &self,
                pid: &str,
                ts: f64,
                aid: &str,
                role: AgentRole,
            ) -> BoxFuture<'_, Result<(), AgentError>> {
                self.inner.emit_playhead_seek(pid, ts, aid, role)
            }
            fn allowed_reference_dirs(&self) -> Vec<std::path::PathBuf> {
                self.allowed_dirs.clone()
            }
            fn resolve_readable_path(
                &self,
                raw_path: &str,
            ) -> BoxFuture<'_, Result<std::path::PathBuf, AgentError>> {
                self.fetch_calls.lock().unwrap().push(raw_path.to_string());
                self.inner.resolve_readable_path(raw_path)
            }
            fn resolve_existing_readable_path(
                &self,
                raw_path: &str,
            ) -> BoxFuture<'_, Result<std::path::PathBuf, AgentError>> {
                self.existing_calls
                    .lock()
                    .unwrap()
                    .push(raw_path.to_string());
                self.inner.resolve_readable_path(raw_path)
            }
        }

        let tmp = std::env::temp_dir().join(format!(
            "solaris_exec_confine_order_{}",
            uuid::Uuid::new_v4()
        ));
        let uploads_dir = tmp.join("uploads");
        let cache_dir = tmp.join(".s3-cache");
        std::fs::create_dir_all(&uploads_dir).unwrap();
        std::fs::create_dir_all(&cache_dir).unwrap();

        let png_bytes = solaris_media_engine::encode_png_rgba(1, 1, &[42, 128, 200, 255]).unwrap();
        let local_upload = uploads_dir.join("local.png");
        let cached_brand_ref = cache_dir.join("brand_ref.png");
        std::fs::write(&local_upload, &png_bytes).unwrap();
        std::fs::write(&cached_brand_ref, &png_bytes).unwrap();

        let mut project = Project::new_default("order_test", AspectPreset::Vertical9x16);
        let pid = project.id.clone();
        project.media_pool.push(MediaAsset {
            id: "m_remote".to_string(),
            name: "remote.png".to_string(),
            path: tmp
                .join("nonexistent_remote.png")
                .to_string_lossy()
                .to_string(),
            kind: MediaKind::Image,
            role_hint: String::new(),
            added_at: chrono::Utc::now(),
            intelligence: MediaIntelligenceManifest::default(),
        });

        let mut brand = BrandPlaybook::solaris_default();
        brand.reference_media = vec![BrandReferenceAsset {
            id: "br1".to_string(),
            name: "brand_ref.png".to_string(),
            kind: BrandReferenceKind::StyleFrame,
            path: cached_brand_ref.to_string_lossy().to_string(),
            notes: String::new(),
            added_at: chrono::Utc::now(),
            intelligence: MediaIntelligenceManifest::default(),
        }];

        let backend = TrackingBackend {
            inner: ExecMockBackend {
                engine: RwLock::new(ProjectEngine::new(project)),
                keyframes: Vec::new(),
                assets: Vec::new(),
            },
            allowed_dirs: vec![uploads_dir.clone()],
            brand,
            fetch_calls: Mutex::new(Vec::new()),
            existing_calls: Mutex::new(Vec::new()),
        };

        // Case 1: file inside allowed_reference_dirs must short-circuit before scanning media_pool or brand_refs
        let out_local = execute_tool(
            &backend,
            "preview.compare_reference",
            json!({
                "project_id": pid,
                "time_sec": 0.5,
                "reference_path": local_upload.to_string_lossy(),
            }),
            CommandMeta::default(),
        )
        .await
        .unwrap();
        assert_eq!(out_local.structured["available"], true);
        assert_eq!(
            backend.fetch_calls.lock().unwrap().len(),
            1,
            "only raw_ref should call resolve_readable_path"
        );
        assert!(
            backend.existing_calls.lock().unwrap().is_empty(),
            "allowed_reference_dirs hit must skip scanning media_pool and brand.reference_media"
        );

        // Case 2: file outside allowed_reference_dirs (e.g. .s3-cache brand ref) must only use resolve_existing_readable_path for loops
        backend.fetch_calls.lock().unwrap().clear();
        backend.existing_calls.lock().unwrap().clear();
        let out_brand = execute_tool(
            &backend,
            "preview.compare_reference",
            json!({
                "project_id": pid,
                "time_sec": 0.5,
                "reference_path": cached_brand_ref.to_string_lossy(),
            }),
            CommandMeta::default(),
        )
        .await
        .unwrap();
        assert_eq!(out_brand.structured["available"], true);
        assert_eq!(
            backend.fetch_calls.lock().unwrap().as_slice(),
            &[cached_brand_ref.to_string_lossy().to_string()],
            "confinement loops must never call resolve_readable_path"
        );
        assert_eq!(
            backend.existing_calls.lock().unwrap().len(),
            2,
            "expected media_pool + brand.reference_media to use resolve_existing_readable_path"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn preview_compare_reference_does_not_stall_single_worker_runtime() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        struct FullFrameBackend {
            inner: ExecMockBackend,
            width: u32,
            height: u32,
            png_base64: String,
        }

        impl SolarisBackend for FullFrameBackend {
            fn list_projects(&self) -> BoxFuture<'_, Result<Vec<Value>, AgentError>> {
                self.inner.list_projects()
            }
            fn create_project(
                &self,
                name: String,
                aspect: Option<AspectPreset>,
                brand: Option<String>,
                prompt: Option<String>,
                template: Option<String>,
            ) -> BoxFuture<'_, Result<Project, AgentError>> {
                self.inner
                    .create_project(name, aspect, brand, prompt, template)
            }
            fn get_project(&self, id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
                self.inner.get_project(id)
            }
            fn apply_op(
                &self,
                id: &str,
                cmd: TimelineCommand,
                meta: CommandMeta,
            ) -> BoxFuture<'_, Result<(OpResult, Project), AgentError>> {
                self.inner.apply_op(id, cmd, meta)
            }
            fn undo(&self, id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
                self.inner.undo(id)
            }
            fn redo(&self, id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
                self.inner.redo(id)
            }
            fn acquire_track_lock(
                &self,
                pid: &str,
                tid: &str,
                aid: &str,
                role: AgentRole,
            ) -> BoxFuture<'_, Result<(), AgentError>> {
                self.inner.acquire_track_lock(pid, tid, aid, role)
            }
            fn release_track_lock(
                &self,
                pid: &str,
                tid: &str,
                aid: &str,
            ) -> BoxFuture<'_, Result<(), AgentError>> {
                self.inner.release_track_lock(pid, tid, aid)
            }
            fn import_media_paths(
                &self,
                pid: &str,
                paths: Vec<(String, Option<String>)>,
            ) -> BoxFuture<'_, Result<Vec<MediaAsset>, AgentError>> {
                self.inner.import_media_paths(pid, paths)
            }
            fn transcribe_media(
                &self,
                pid: &str,
                mid: &str,
                lang: Option<String>,
            ) -> BoxFuture<'_, Result<Vec<TranscriptWord>, AgentError>> {
                self.inner.transcribe_media(pid, mid, lang)
            }
            fn extract_keyframes(
                &self,
                pid: &str,
                mid: &str,
                ts: Vec<f64>,
            ) -> BoxFuture<'_, Result<Vec<KeyframeResult>, AgentError>> {
                self.inner.extract_keyframes(pid, mid, ts)
            }
            fn capture_preview_frame(
                &self,
                _pid: &str,
                ts: f64,
            ) -> BoxFuture<'_, Result<CapturedFrame, AgentError>> {
                let width = self.width;
                let height = self.height;
                let png_base64 = self.png_base64.clone();
                Box::pin(async move {
                    Ok(CapturedFrame {
                        time_sec: ts,
                        width,
                        height,
                        png_base64,
                        note: "full-frame-mock".to_string(),
                    })
                })
            }
            fn list_brands(&self) -> BoxFuture<'_, Result<Vec<BrandPlaybook>, AgentError>> {
                self.inner.list_brands()
            }
            fn get_brand(&self, bid: &str) -> BoxFuture<'_, Result<BrandPlaybook, AgentError>> {
                self.inner.get_brand(bid)
            }
            fn list_assets(&self) -> BoxFuture<'_, Result<Vec<SavedCodeAsset>, AgentError>> {
                self.inner.list_assets()
            }
            fn save_asset(
                &self,
                a: SavedCodeAsset,
            ) -> BoxFuture<'_, Result<SavedCodeAsset, AgentError>> {
                self.inner.save_asset(a)
            }
            fn start_export(
                &self,
                pid: &str,
                req: ExportRequest,
            ) -> BoxFuture<'_, Result<ExportJobStatus, AgentError>> {
                self.inner.start_export(pid, req)
            }
            fn emit_cursor_pulse(
                &self,
                pid: &str,
                aid: &str,
                role: AgentRole,
                anchor: &str,
                label: &str,
            ) -> BoxFuture<'_, Result<(), AgentError>> {
                self.inner.emit_cursor_pulse(pid, aid, role, anchor, label)
            }
            fn emit_playhead_seek(
                &self,
                pid: &str,
                ts: f64,
                aid: &str,
                role: AgentRole,
            ) -> BoxFuture<'_, Result<(), AgentError>> {
                self.inner.emit_playhead_seek(pid, ts, aid, role)
            }
            fn resolve_readable_path(
                &self,
                raw_path: &str,
            ) -> BoxFuture<'_, Result<std::path::PathBuf, AgentError>> {
                self.inner.resolve_readable_path(raw_path)
            }
        }

        let (proj_w, proj_h) = (1080u32, 1920u32);
        let (ref_w, ref_h) = (720u32, 1280u32);
        let mut proj_rgba = vec![0u8; (proj_w * proj_h * 4) as usize];
        for (i, px) in proj_rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px[0] = (i % 251) as u8;
            px[1] = ((i / 7) % 251) as u8;
            px[2] = ((i / 19) % 251) as u8;
            px[3] = 255;
        }
        let mut ref_rgba = vec![0u8; (ref_w * ref_h * 4) as usize];
        for (i, px) in ref_rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px[0] = ((i + 13) % 251) as u8;
            px[1] = ((i / 5) % 251) as u8;
            px[2] = ((i / 17) % 251) as u8;
            px[3] = 255;
        }

        let proj_png = solaris_media_engine::encode_png_rgba(proj_w, proj_h, &proj_rgba).unwrap();
        let ref_png = solaris_media_engine::encode_png_rgba(ref_w, ref_h, &ref_rgba).unwrap();
        let proj_b64 = base64::engine::general_purpose::STANDARD.encode(&proj_png);

        let ref_path = std::env::temp_dir().join(format!(
            "solaris_ref_nonblocking_{}.png",
            uuid::Uuid::new_v4()
        ));
        std::fs::write(&ref_path, &ref_png).unwrap();

        let mut project =
            Project::new_default("compare_ref_nonblocking", AspectPreset::Vertical9x16);
        let pid = project.id.clone();
        project.media_pool.push(MediaAsset {
            id: "m_ref_hd".to_string(),
            name: "ref_hd.png".to_string(),
            path: ref_path.to_string_lossy().to_string(),
            kind: MediaKind::Image,
            role_hint: String::new(),
            added_at: chrono::Utc::now(),
            intelligence: MediaIntelligenceManifest::default(),
        });

        let backend = FullFrameBackend {
            inner: ExecMockBackend {
                engine: RwLock::new(ProjectEngine::new(project)),
                keyframes: Vec::new(),
                assets: Vec::new(),
            },
            width: proj_w,
            height: proj_h,
            png_base64: proj_b64,
        };

        let stop = Arc::new(AtomicBool::new(false));
        let stop_timer = Arc::clone(&stop);
        let tick = Duration::from_millis(5);
        let timer_handle = tokio::spawn(async move {
            let mut max_jitter = Duration::ZERO;
            let mut ticks = 0usize;
            while !stop_timer.load(Ordering::Relaxed) {
                let start = Instant::now();
                tokio::time::sleep(tick).await;
                let jitter = start.elapsed().saturating_sub(tick);
                if jitter > max_jitter {
                    max_jitter = jitter;
                }
                ticks += 1;
            }
            (max_jitter, ticks)
        });

        tokio::task::yield_now().await;

        let out = execute_tool(
            &backend,
            "preview.compare_reference",
            json!({
                "project_id": pid,
                "time_sec": 0.5,
                "reference_path": ref_path.to_string_lossy(),
            }),
            CommandMeta::default(),
        )
        .await
        .unwrap();

        stop.store(true, Ordering::Relaxed);
        let (max_jitter, ticks) = timer_handle.await.unwrap();
        let _ = std::fs::remove_file(&ref_path);

        eprintln!(
            "preview.compare_reference single-worker max timer jitter: {:?} across {ticks} ticks",
            max_jitter
        );

        assert_eq!(out.structured["available"], true);
        assert_eq!(out.structured["width"], proj_w);
        assert_eq!(out.structured["height"], proj_h);
        assert!(
            max_jitter < Duration::from_millis(40),
            "preview.compare_reference stalled single-worker Tokio runtime by {:?} (expected < 40ms)",
            max_jitter
        );
    }

    #[tokio::test]
    async fn schema_and_exec_parity_for_m1_tools() {
        let specs = crate::tools::schemas::all_tools();
        let find_props = |name: &str| {
            specs
                .iter()
                .find(|s| s.mcp_name == name)
                .expect("tool spec present")
                .input_schema["properties"]
                .as_object()
                .expect("properties object")
                .clone()
        };

        // 1. audio.set_mix exposes M4 audio FX fields
        let audio_props = find_props("audio.set_mix");
        for key in [
            "carve_against_voice",
            "highpass_hz",
            "presence_db",
            "compress",
        ] {
            assert!(
                audio_props.contains_key(key),
                "audio.set_mix schema missing '{key}'"
            );
        }

        // 2. gfx.place & gfx.update_clip expose motion_assertions
        for tool in ["gfx.place", "gfx.update_clip"] {
            let props = find_props(tool);
            assert!(
                props.contains_key("motion_assertions"),
                "{tool} schema missing 'motion_assertions'"
            );
        }

        // 3. color.place_grade_clip exposes vignette, grain, look_preset
        let grade_props = find_props("color.place_grade_clip");
        for key in ["vignette", "grain", "look_preset"] {
            assert!(
                grade_props.contains_key(key),
                "color.place_grade_clip schema missing '{key}'"
            );
        }

        // Exercise execution paths end-to-end
        let project = Project::new_default("parity_test", AspectPreset::Vertical9x16);
        let pid = project.id.clone();
        let backend = ExecMockBackend {
            engine: RwLock::new(ProjectEngine::new(project)),
            keyframes: Vec::new(),
            assets: Vec::new(),
        };

        // color.place_grade_clip persists vignette, grain, look_preset
        execute_tool(
            &backend,
            "color.place_grade_clip",
            json!({
                "project_id": pid,
                "clip_id": "fx1",
                "start_sec": 0.0,
                "duration_sec": 3.0,
                "vignette": 0.35,
                "grain": 0.15,
                "look_preset": "solar-warm"
            }),
            CommandMeta::default(),
        )
        .await
        .unwrap();
        {
            let proj = backend.get_project(&pid).await.unwrap();
            let fx = proj.tracks.iter().find(|t| t.id == "fx").unwrap();
            let ClipKind::Grade { grade } = &fx.clips[0].payload else {
                panic!("expected Grade clip");
            };
            assert!((grade.vignette - 0.35).abs() < 1e-9);
            assert!((grade.grain - 0.15).abs() < 1e-9);
            assert_eq!(grade.look_preset.as_deref(), Some("solar-warm"));
        }

        // gfx.place & gfx.update_clip persist motion_assertions
        let html = r#"<div class="clip" data-start="0" data-duration="2"><div class="headline">Hi</div></div>"#;
        execute_tool(
            &backend,
            "gfx.place",
            json!({
                "project_id": pid,
                "clip_id": "g_ma",
                "label": "Assertion Card",
                "start_sec": 0.0,
                "duration_sec": 2.0,
                "inline_html": html,
                "motion_assertions": [{
                    "selector": ".headline",
                    "min_opacity": 0.9,
                    "visible_at_sec": 0.5,
                    "no_overflow": true
                }]
            }),
            CommandMeta::default(),
        )
        .await
        .unwrap();
        {
            let proj = backend.get_project(&pid).await.unwrap();
            let g1 = proj.tracks.iter().find(|t| t.id == "g1").unwrap();
            let ClipKind::Gfx { gfx } = &g1.clips[0].payload else {
                panic!("expected Gfx clip");
            };
            assert_eq!(gfx.motion_assertions.len(), 1);
            assert_eq!(gfx.motion_assertions[0].selector, ".headline");
            assert!(gfx.motion_assertions[0].no_overflow);
        }

        execute_tool(
            &backend,
            "gfx.update_clip",
            json!({
                "project_id": pid,
                "clip_id": "g_ma",
                "motion_assertions": [{
                    "selector": ".clip",
                    "min_opacity": 1.0,
                    "visible_at_sec": 1.0,
                    "no_overflow": false
                }]
            }),
            CommandMeta::default(),
        )
        .await
        .unwrap();
        {
            let proj = backend.get_project(&pid).await.unwrap();
            let g1 = proj.tracks.iter().find(|t| t.id == "g1").unwrap();
            let ClipKind::Gfx { gfx } = &g1.clips[0].payload else {
                panic!("expected Gfx clip");
            };
            assert_eq!(gfx.motion_assertions.len(), 1);
            assert_eq!(gfx.motion_assertions[0].selector, ".clip");
            assert_eq!(gfx.motion_assertions[0].visible_at_sec, Some(1.0));
        }

        // preview.capture_review_sheets with include_hook offloads PNG composition cleanly
        let review_out = execute_tool(
            &backend,
            "preview.capture_review_sheets",
            json!({
                "project_id": pid,
                "modes": ["beats"],
                "max_beats": 4,
                "include_hook": true
            }),
            CommandMeta::default(),
        )
        .await
        .unwrap();
        assert_eq!(review_out.images_png_base64.len(), 1);
        assert_eq!(review_out.structured["sheets"][0]["mode"], "beats");
    }

    #[tokio::test]
    async fn t2_track_supports_captions_and_gfx_title_placement_and_updates() {
        let project = Project::new_default("t2_tools_test", AspectPreset::Vertical9x16);
        let pid = project.id.clone();
        let backend = ExecMockBackend {
            engine: RwLock::new(ProjectEngine::new(project)),
            keyframes: Vec::new(),
            assets: Vec::new(),
        };
        let meta = CommandMeta::default();

        // 1. captions.place_script onto track_id: "t2" leaves T1 untouched and places on T2
        let cap_out = execute_tool(
            &backend,
            "captions.place_script",
            json!({
                "project_id": pid,
                "track_id": "t2",
                "preset": "minimal",
                "words_per_burst": 4,
                "y": -0.25,
                "segments": [
                    { "text": "Kinetic chapter headline", "start_sec": 0.0, "duration_sec": 2.5 }
                ]
            }),
            meta.clone(),
        )
        .await
        .unwrap();
        assert_eq!(cap_out.structured["placed_count"], 1);
        assert_eq!(cap_out.structured["track_id"], "t2");
        assert!(cap_out.text.contains("T2"));

        let t2_cap_id = {
            let proj = backend.get_project(&pid).await.unwrap();
            assert!(
                proj.tracks
                    .iter()
                    .find(|t| t.id == "t1")
                    .unwrap()
                    .clips
                    .is_empty(),
                "T1 must remain empty when placing onto T2"
            );
            let t2 = proj.tracks.iter().find(|t| t.id == "t2").unwrap();
            assert_eq!(t2.clips.len(), 1);
            assert!((t2.clips[0].transform.y - -0.25).abs() < 1e-6);
            t2.clips[0].id.clone()
        };

        // 2. captions.set_style & captions.update_clip target T2 cleanly (explicit and auto-detected)
        execute_tool(
            &backend,
            "captions.set_style",
            json!({
                "project_id": pid,
                "track_id": "t2",
                "preset": "karaoke",
                "highlight_color": "#F05A00"
            }),
            meta.clone(),
        )
        .await
        .unwrap();
        execute_tool(
            &backend,
            "captions.update_clip",
            json!({
                "project_id": pid,
                "clip_id": t2_cap_id,
                "text": "Updated chapter title"
            }),
            meta.clone(),
        )
        .await
        .unwrap();
        {
            let proj = backend.get_project(&pid).await.unwrap();
            let t2 = proj.tracks.iter().find(|t| t.id == "t2").unwrap();
            let ClipKind::Caption { caption } = &t2.clips[0].payload else {
                panic!("expected Caption clip on T2");
            };
            assert_eq!(caption.preset, CaptionPreset::Karaoke);
            assert_eq!(caption.highlight_color, "#F05A00");
            assert_eq!(t2.clips[0].label, "Updated chapter title");
        }

        // 3. captions.* rejects non-Text tracks (e.g. "g1")
        assert!(
            execute_tool(
                &backend,
                "captions.place_script",
                json!({
                    "project_id": pid,
                    "track_id": "g1",
                    "segments": [{ "text": "Bad", "start_sec": 0.0, "duration_sec": 1.0 }]
                }),
                meta.clone(),
            )
            .await
            .is_err()
        );

        // 4. gfx.place onto track_id: "t2" + gfx.update_clip (auto-resolving "t2" without track_id)
        execute_tool(
            &backend,
            "gfx.place",
            json!({
                "project_id": pid,
                "track_id": "t2",
                "clip_id": "t2-title-1",
                "label": "Hero Kinetic Title",
                "start_sec": 2.6,
                "duration_sec": 2.4,
                "inline_html": "<div class=\"clip\" data-start=\"0\" data-duration=\"2.4\" style=\"color:var(--brand-ink)\">TITLE</div>",
                "props": { "title": "V1" }
            }),
            meta.clone(),
        )
        .await
        .unwrap();
        backend
            .apply_op(
                &pid,
                TimelineCommand::UpdateClipTransform {
                    track_id: "t2".into(),
                    clip_id: "t2-title-1".into(),
                    transform: Transform2D {
                        y: -0.18,
                        ..Transform2D::default()
                    },
                },
                meta.clone(),
            )
            .await
            .unwrap();

        // Update without passing track_id: must locate clip on T2 and keep it on T2 (not G1)
        execute_tool(
            &backend,
            "gfx.update_clip",
            json!({
                "project_id": pid,
                "clip_id": "t2-title-1",
                "label": "Refined Kinetic Title",
                "props": { "subtitle": "V2" }
            }),
            meta.clone(),
        )
        .await
        .unwrap();
        {
            let proj = backend.get_project(&pid).await.unwrap();
            assert!(
                proj.tracks
                    .iter()
                    .find(|t| t.id == "g1")
                    .unwrap()
                    .clips
                    .is_empty(),
                "G1 must stay empty when updating a T2 GFX title"
            );
            let t2 = proj.tracks.iter().find(|t| t.id == "t2").unwrap();
            let title_clip = t2.clips.iter().find(|c| c.id == "t2-title-1").unwrap();
            assert_eq!(title_clip.label, "Refined Kinetic Title");
            assert!((title_clip.transform.y - -0.18).abs() < 1e-6);
            let ClipKind::Gfx { gfx } = &title_clip.payload else {
                panic!("expected Gfx clip on T2");
            };
            assert_eq!(gfx.props["title"], "V1");
            assert_eq!(gfx.props["subtitle"], "V2");
        }

        // 5. gfx.place rejects non-overlay tracks (e.g. "v1")
        assert!(
            execute_tool(
                &backend,
                "gfx.place",
                json!({
                    "project_id": pid,
                    "track_id": "v1",
                    "clip_id": "bad-gfx",
                    "label": "Bad",
                    "start_sec": 0.0,
                    "duration_sec": 1.0,
                    "inline_html": "<div class=\"clip\" data-start=\"0\" data-duration=\"1\">Bad</div>"
                }),
                meta,
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn editorial_serif_caption_tools_apply_font_and_highlight_defaults_and_overrides() {
        let mut project = Project::new_default("editorial_serif_caps", AspectPreset::Vertical9x16);
        let pid = project.id.clone();
        project.media_pool.push(MediaAsset {
            id: "m1".into(),
            name: "talk.mp4".into(),
            kind: MediaKind::Video,
            role_hint: "a_roll".into(),
            path: "/tmp/talk.mp4".into(),
            added_at: project.created_at,
            intelligence: MediaIntelligenceManifest {
                analyzed: true,
                duration_sec: 4.0,
                has_audio: true,
                transcript: vec![
                    TranscriptWord {
                        word: "Clean".into(),
                        start_sec: 0.1,
                        end_sec: 0.5,
                    },
                    TranscriptWord {
                        word: "editorial".into(),
                        start_sec: 0.5,
                        end_sec: 1.0,
                    },
                ],
                ..MediaIntelligenceManifest::default()
            },
        });
        let mut engine = ProjectEngine::new(project);
        let meta = CommandMeta::default();
        engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "v1".into(),
                    clip: Clip {
                        id: "v1-1".into(),
                        label: "talk".into(),
                        start_sec: 0.0,
                        duration_sec: 3.0,
                        source_in_sec: 0.0,
                        transform: Transform2D::default(),
                        audio: AudioSettings::default(),
                        payload: ClipKind::Media {
                            media_id: "m1".into(),
                            ken_burns: false,
                        },
                        transition_in: None,
                        playback_rate: None,
                        speed_ramp: None,
                    },
                },
                meta.clone(),
            )
            .unwrap();
        let backend = ExecMockBackend {
            engine: RwLock::new(engine),
            keyframes: Vec::new(),
            assets: Vec::new(),
        };

        // 1. generate_from_transcript with editorial_serif defaults Sora -> Instrument Serif + #E8C57B
        execute_tool(
            &backend,
            "captions.generate_from_transcript",
            json!({ "project_id": pid, "preset": "editorial_serif" }),
            meta.clone(),
        )
        .await
        .unwrap();
        {
            let proj = backend.get_project(&pid).await.unwrap();
            let t1 = proj.tracks.iter().find(|t| t.id == "t1").unwrap();
            let ClipKind::Caption { caption } = &t1.clips[0].payload else {
                panic!("expected caption");
            };
            assert_eq!(caption.preset, CaptionPreset::EditorialSerif);
            assert_eq!(caption.font_family, "Instrument Serif");
            assert_eq!(caption.highlight_color, "#E8C57B");
        }

        // 2. generate_from_transcript honors explicit font_family and highlight_color overrides
        execute_tool(
            &backend,
            "captions.generate_from_transcript",
            json!({
                "project_id": pid,
                "preset": "editorial_serif",
                "font_family": "Inter",
                "highlight_color": "#D4AF37"
            }),
            meta.clone(),
        )
        .await
        .unwrap();
        {
            let proj = backend.get_project(&pid).await.unwrap();
            let t1 = proj.tracks.iter().find(|t| t.id == "t1").unwrap();
            let ClipKind::Caption { caption } = &t1.clips[0].payload else {
                panic!("expected caption");
            };
            assert_eq!(caption.font_family, "Inter");
            assert_eq!(caption.highlight_color, "#D4AF37");
        }

        // 3. place_script with editorial_serif applies defaults and supports explicit overrides
        execute_tool(
            &backend,
            "captions.place_script",
            json!({
                "project_id": pid,
                "track_id": "t2",
                "preset": "editorial_serif",
                "segments": [{ "text": "Editorial title card", "start_sec": 0.0, "duration_sec": 2.0 }]
            }),
            meta.clone(),
        )
        .await
        .unwrap();
        {
            let proj = backend.get_project(&pid).await.unwrap();
            let t2 = proj.tracks.iter().find(|t| t.id == "t2").unwrap();
            let ClipKind::Caption { caption } = &t2.clips[0].payload else {
                panic!("expected caption on T2");
            };
            assert_eq!(caption.preset, CaptionPreset::EditorialSerif);
            assert_eq!(caption.font_family, "Instrument Serif");
            assert_eq!(caption.highlight_color, "#E8C57B");
        }

        // 4. set_style switching Sora -> editorial_serif updates font_family to Instrument Serif,
        // while preserving custom non-Sora font_family
        execute_tool(
            &backend,
            "captions.place_script",
            json!({
                "project_id": pid,
                "track_id": "t1",
                "preset": "minimal",
                "segments": [{ "text": "Default Sora start", "start_sec": 0.0, "duration_sec": 2.0 }]
            }),
            meta.clone(),
        )
        .await
        .unwrap();
        execute_tool(
            &backend,
            "captions.set_style",
            json!({ "project_id": pid, "track_id": "t1", "preset": "editorial_serif" }),
            meta.clone(),
        )
        .await
        .unwrap();
        {
            let proj = backend.get_project(&pid).await.unwrap();
            let t1 = proj.tracks.iter().find(|t| t.id == "t1").unwrap();
            let ClipKind::Caption { caption } = &t1.clips[0].payload else {
                panic!("expected caption on T1");
            };
            assert_eq!(caption.preset, CaptionPreset::EditorialSerif);
            assert_eq!(caption.font_family, "Instrument Serif");
        }

        // Custom font ("Inter") is preserved when switching preset to editorial_serif without font_family
        execute_tool(
            &backend,
            "captions.set_style",
            json!({
                "project_id": pid,
                "track_id": "t1",
                "preset": "minimal",
                "font_family": "Inter"
            }),
            meta.clone(),
        )
        .await
        .unwrap();
        execute_tool(
            &backend,
            "captions.set_style",
            json!({ "project_id": pid, "track_id": "t1", "preset": "editorial_serif" }),
            meta,
        )
        .await
        .unwrap();
        let final_proj = backend.get_project(&pid).await.unwrap();
        let final_t1 = final_proj.tracks.iter().find(|t| t.id == "t1").unwrap();
        let ClipKind::Caption { caption } = &final_t1.clips[0].payload else {
            panic!("expected caption on T1");
        };
        assert_eq!(caption.preset, CaptionPreset::EditorialSerif);
        assert_eq!(caption.font_family, "Inter");
    }

    #[tokio::test]
    async fn timeline_set_transform_warns_when_scaling_down_gfx_overlay_below_099() {
        let proj = Project::new_default("set_transform_scale_warn", AspectPreset::Vertical9x16);
        let pid = proj.id.clone();
        let mut engine = ProjectEngine::new(proj);
        let meta = CommandMeta::default();
        engine
            .apply(
                TimelineCommand::PlaceGfx {
                    track_id: "g1".into(),
                    clip_id: "g1-pill".into(),
                    label: "Pill".into(),
                    start_sec: 0.0,
                    duration_sec: 3.0,
                    gfx: GfxInstance {
                        asset_id: None,
                        props: json!({}),
                        inline_html: Some(r#"<div class="clip">Pill</div>"#.into()),
                        motion_assertions: Vec::new(),
                    },
                },
                meta.clone(),
            )
            .unwrap();
        let backend = ExecMockBackend {
            engine: RwLock::new(engine),
            keyframes: Vec::new(),
            assets: Vec::new(),
        };

        let down_out = execute_tool(
            &backend,
            "timeline.set_transform",
            json!({
                "project_id": pid,
                "track_id": "g1",
                "clip_id": "g1-pill",
                "scale": 0.94
            }),
            meta.clone(),
        )
        .await
        .unwrap();
        let warn = down_out.structured["scale_font_floor_warning"]
            .as_str()
            .expect("expected scale_font_floor_warning for scale 0.94 on g1 GFX");
        assert!(warn.contains("15px"), "got {warn}");
        assert!(warn.contains("14px CSS"), "got {warn}");

        let reset_out = execute_tool(
            &backend,
            "timeline.set_transform",
            json!({
                "project_id": pid,
                "track_id": "g1",
                "clip_id": "g1-pill",
                "scale": 1.0
            }),
            meta,
        )
        .await
        .unwrap();
        assert!(
            reset_out
                .structured
                .get("scale_font_floor_warning")
                .is_none()
        );
    }

    #[tokio::test]
    async fn capture_review_sheets_uses_single_batch_capture_preview_frames_call() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct BatchCountingBackend {
            inner: ExecMockBackend,
            single_calls: AtomicUsize,
            batch_calls: AtomicUsize,
            batch_timestamps_len: AtomicUsize,
        }

        impl SolarisBackend for BatchCountingBackend {
            fn list_projects(&self) -> BoxFuture<'_, Result<Vec<Value>, AgentError>> {
                self.inner.list_projects()
            }
            fn create_project(
                &self,
                name: String,
                aspect: Option<AspectPreset>,
                brand: Option<String>,
                prompt: Option<String>,
                template: Option<String>,
            ) -> BoxFuture<'_, Result<Project, AgentError>> {
                self.inner
                    .create_project(name, aspect, brand, prompt, template)
            }
            fn get_project(&self, id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
                self.inner.get_project(id)
            }
            fn apply_op(
                &self,
                id: &str,
                cmd: TimelineCommand,
                meta: CommandMeta,
            ) -> BoxFuture<'_, Result<(OpResult, Project), AgentError>> {
                self.inner.apply_op(id, cmd, meta)
            }
            fn undo(&self, id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
                self.inner.undo(id)
            }
            fn redo(&self, id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
                self.inner.redo(id)
            }
            fn acquire_track_lock(
                &self,
                pid: &str,
                tid: &str,
                aid: &str,
                role: AgentRole,
            ) -> BoxFuture<'_, Result<(), AgentError>> {
                self.inner.acquire_track_lock(pid, tid, aid, role)
            }
            fn release_track_lock(
                &self,
                pid: &str,
                tid: &str,
                aid: &str,
            ) -> BoxFuture<'_, Result<(), AgentError>> {
                self.inner.release_track_lock(pid, tid, aid)
            }
            fn import_media_paths(
                &self,
                pid: &str,
                paths: Vec<(String, Option<String>)>,
            ) -> BoxFuture<'_, Result<Vec<MediaAsset>, AgentError>> {
                self.inner.import_media_paths(pid, paths)
            }
            fn transcribe_media(
                &self,
                pid: &str,
                mid: &str,
                lang: Option<String>,
            ) -> BoxFuture<'_, Result<Vec<TranscriptWord>, AgentError>> {
                self.inner.transcribe_media(pid, mid, lang)
            }
            fn extract_keyframes(
                &self,
                pid: &str,
                mid: &str,
                ts: Vec<f64>,
            ) -> BoxFuture<'_, Result<Vec<KeyframeResult>, AgentError>> {
                self.inner.extract_keyframes(pid, mid, ts)
            }
            fn capture_preview_frame(
                &self,
                pid: &str,
                ts: f64,
            ) -> BoxFuture<'_, Result<CapturedFrame, AgentError>> {
                self.single_calls.fetch_add(1, Ordering::SeqCst);
                self.inner.capture_preview_frame(pid, ts)
            }
            fn capture_preview_frames(
                &self,
                pid: &str,
                timestamps_sec: Vec<f64>,
            ) -> BoxFuture<'_, Result<Vec<Result<CapturedFrame, AgentError>>, AgentError>>
            {
                self.batch_calls.fetch_add(1, Ordering::SeqCst);
                self.batch_timestamps_len
                    .fetch_add(timestamps_sec.len(), Ordering::SeqCst);
                let pid = pid.to_string();
                Box::pin(async move {
                    let mut out = Vec::with_capacity(timestamps_sec.len());
                    for ts in timestamps_sec {
                        out.push(self.inner.capture_preview_frame(&pid, ts).await);
                    }
                    Ok(out)
                })
            }
            fn list_brands(&self) -> BoxFuture<'_, Result<Vec<BrandPlaybook>, AgentError>> {
                self.inner.list_brands()
            }
            fn get_brand(&self, bid: &str) -> BoxFuture<'_, Result<BrandPlaybook, AgentError>> {
                self.inner.get_brand(bid)
            }
            fn list_assets(&self) -> BoxFuture<'_, Result<Vec<SavedCodeAsset>, AgentError>> {
                self.inner.list_assets()
            }
            fn save_asset(
                &self,
                a: SavedCodeAsset,
            ) -> BoxFuture<'_, Result<SavedCodeAsset, AgentError>> {
                self.inner.save_asset(a)
            }
            fn start_export(
                &self,
                pid: &str,
                req: ExportRequest,
            ) -> BoxFuture<'_, Result<ExportJobStatus, AgentError>> {
                self.inner.start_export(pid, req)
            }
            fn emit_cursor_pulse(
                &self,
                pid: &str,
                aid: &str,
                role: AgentRole,
                anchor: &str,
                label: &str,
            ) -> BoxFuture<'_, Result<(), AgentError>> {
                self.inner.emit_cursor_pulse(pid, aid, role, anchor, label)
            }
            fn emit_playhead_seek(
                &self,
                pid: &str,
                t: f64,
                aid: &str,
                role: AgentRole,
            ) -> BoxFuture<'_, Result<(), AgentError>> {
                self.inner.emit_playhead_seek(pid, t, aid, role)
            }
        }

        let proj = Project::new_default("review_sheets_batch", AspectPreset::Vertical9x16);
        let pid = proj.id.clone();
        let mut engine = ProjectEngine::new(proj);
        let meta = CommandMeta::default();
        for (idx, start) in [0.0, 3.0, 6.0].iter().enumerate() {
            engine
                .apply(
                    TimelineCommand::PlaceGfx {
                        track_id: "g1".into(),
                        clip_id: format!("g1-scene-{idx}"),
                        label: format!("Scene {idx}"),
                        start_sec: *start,
                        duration_sec: 3.0,
                        gfx: GfxInstance {
                            asset_id: None,
                            props: json!({}),
                            inline_html: Some(format!(r#"<div class="clip">Scene {idx}</div>"#)),
                            motion_assertions: Vec::new(),
                        },
                    },
                    meta.clone(),
                )
                .unwrap();
        }

        let backend = BatchCountingBackend {
            inner: ExecMockBackend {
                engine: RwLock::new(engine),
                keyframes: Vec::new(),
                assets: Vec::new(),
            },
            single_calls: AtomicUsize::new(0),
            batch_calls: AtomicUsize::new(0),
            batch_timestamps_len: AtomicUsize::new(0),
        };

        let out = execute_tool(
            &backend,
            "preview.capture_review_sheets",
            json!({
                "project_id": pid,
                "modes": ["cut_seams", "beats", "phone_360"],
                "include_hook": true
            }),
            meta,
        )
        .await
        .expect("capture_review_sheets must succeed");

        assert_eq!(
            backend.single_calls.load(Ordering::SeqCst),
            0,
            "preview.capture_review_sheets must not call single-frame capture_preview_frame"
        );
        assert_eq!(
            backend.batch_calls.load(Ordering::SeqCst),
            1,
            "preview.capture_review_sheets must invoke capture_preview_frames exactly once across all modes"
        );
        assert!(
            backend.batch_timestamps_len.load(Ordering::SeqCst) > 10,
            "expected flattened multi-mode timestamps in single batch"
        );
        assert_eq!(out.images_png_base64.len(), 3);
    }

    #[test]
    fn apply_color_grade_patch_preserves_lut_path_trim_contract() {
        let mut set_grade = ColorGrade::default();
        apply_color_grade_patch(
            &mut set_grade,
            &json!({
                "lift": { "r": 0.05, "g": -0.02, "b": 0.01 },
                "gamma": { "r": 0.02 },
                "gain": { "b": -0.03 },
                "contrast": 1.2,
                "saturation": 0.9,
                "exposure": 0.15,
                "brightness": 0.05,
                "temp": 0.3,
                "tint": -0.1,
                "lut_path": "  brands/demo/luts/film.cube  ",
                "lut_intensity": 0.6,
                "vignette": 0.25,
                "grain": 0.1,
                "look_preset": "  solar-warm  "
            }),
            false,
        );
        assert_eq!(set_grade.lift.r, 0.05);
        assert_eq!(set_grade.lift.g, -0.02);
        assert_eq!(set_grade.lift.b, 0.01);
        assert_eq!(set_grade.gamma.r, 0.02);
        assert_eq!(set_grade.gain.b, -0.03);
        assert_eq!(set_grade.contrast, 1.2);
        assert_eq!(set_grade.saturation, 0.9);
        assert_eq!(set_grade.exposure, 0.15);
        assert_eq!(set_grade.brightness, 0.05);
        assert_eq!(set_grade.temp, 0.3);
        assert_eq!(set_grade.tint, -0.1);
        assert_eq!(
            set_grade.lut_path.as_deref(),
            Some("  brands/demo/luts/film.cube  ")
        );
        assert_eq!(set_grade.lut_intensity, 0.6);
        assert_eq!(set_grade.vignette, 0.25);
        assert_eq!(set_grade.grain, 0.1);
        assert_eq!(set_grade.look_preset.as_deref(), Some("solar-warm"));

        // Explicit null clears lut_path and look_preset
        apply_color_grade_patch(
            &mut set_grade,
            &json!({ "lut_path": null, "look_preset": null }),
            false,
        );
        assert_eq!(set_grade.lut_path, None);
        assert_eq!(set_grade.look_preset, None);

        // place_grade_clip trims lut_path strings
        let mut clip_grade = ColorGrade::default();
        apply_color_grade_patch(
            &mut clip_grade,
            &json!({ "lut_path": "  brands/demo/luts/film.cube  " }),
            true,
        );
        assert_eq!(
            clip_grade.lut_path.as_deref(),
            Some("brands/demo/luts/film.cube")
        );

        // Whitespace-only lut_path clears to None
        apply_color_grade_patch(&mut clip_grade, &json!({ "lut_path": "   " }), true);
        assert_eq!(clip_grade.lut_path, None);
    }

    #[test]
    fn map_transcript_to_timeline_accounts_for_playback_rate() {
        let words = vec![
            TranscriptWord {
                word: "hello".to_string(),
                start_sec: 0.0,
                end_sec: 1.5,
            },
            TranscriptWord {
                word: "fast".to_string(),
                start_sec: 3.0,
                end_sec: 4.5,
            },
            TranscriptWord {
                word: "tail".to_string(),
                start_sec: 5.4,
                end_sec: 6.0,
            },
        ];

        // 1.5x speed: 4.0s timeline clip starting at 2.0s covers 6.0s of source [0.0, 6.0]
        let fast_clip = Clip {
            id: "c-fast".to_string(),
            label: "Fast".to_string(),
            start_sec: 2.0,
            duration_sec: 4.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m1".to_string(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: Some(1.5),
            speed_ramp: None,
        };
        let mapped_fast = map_transcript_to_timeline(&words, "m1", &[&fast_clip]);
        assert_eq!(
            mapped_fast.len(),
            3,
            "tail word must not be dropped at 1.5x"
        );
        assert!((mapped_fast[0].start_sec - 2.0).abs() < 1e-6);
        assert!((mapped_fast[0].end_sec - 3.0).abs() < 1e-6);
        assert!((mapped_fast[1].start_sec - 4.0).abs() < 1e-6);
        assert!((mapped_fast[1].end_sec - 5.0).abs() < 1e-6);
        assert!((mapped_fast[2].start_sec - 5.6).abs() < 1e-6);
        assert!((mapped_fast[2].end_sec - 6.0).abs() < 1e-6);

        // 0.5x speed: 6.0s timeline clip starting at 1.0s with source_in 2.0s covers 3.0s of source [2.0, 5.0]
        let slow_clip = Clip {
            id: "c-slow".to_string(),
            label: "Slow".to_string(),
            start_sec: 1.0,
            duration_sec: 6.0,
            source_in_sec: 2.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m1".to_string(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: Some(0.5),
            speed_ramp: None,
        };
        let mapped_slow = map_transcript_to_timeline(&words, "m1", &[&slow_clip]);
        assert_eq!(mapped_slow.len(), 1);
        assert_eq!(mapped_slow[0].word, "fast");
        assert!((mapped_slow[0].start_sec - 3.0).abs() < 1e-6);
        assert!((mapped_slow[0].end_sec - 6.0).abs() < 1e-6);
    }

    #[tokio::test]
    async fn captions_place_script_replaces_and_places_in_single_atomic_batch() {
        let mut proj = Project::new_default("script_batch", AspectPreset::Vertical9x16);
        let pid = proj.id.clone();
        // Seed an existing caption clip on T1
        let t1 = proj.tracks.iter_mut().find(|t| t.id == "t1").unwrap();
        t1.clips.push(Clip {
            id: "old-cap-1".to_string(),
            label: "Old".to_string(),
            start_sec: 0.0,
            duration_sec: 1.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Caption {
                caption: CaptionBlock {
                    words: Vec::new(),
                    preset: CaptionPreset::NeonGlow,
                    font_family: "Inter".to_string(),
                    highlight_color: "#F7B733".to_string(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });
        let initial_rev = proj.revision;
        let backend = ExecMockBackend {
            engine: RwLock::new(ProjectEngine::new(proj)),
            keyframes: Vec::new(),
            assets: Vec::new(),
        };

        let out = execute_tool(
            &backend,
            "captions.place_script",
            json!({
                "project_id": pid,
                "replace_existing": true,
                "segments": [
                    { "start_sec": 0.0, "duration_sec": 2.0, "text": "First burst here" },
                    { "start_sec": 2.0, "duration_sec": 2.0, "text": "Second burst here" }
                ]
            }),
            CommandMeta::default(),
        )
        .await
        .expect("captions.place_script should succeed");
        assert_eq!(out.structured["placed_count"], 2);

        let updated = backend.get_project(&pid).await.unwrap();
        assert_eq!(
            updated.revision,
            initial_rev + 1,
            "captions.place_script should commit delete+place in a single atomic batch op"
        );
        let t1_after = updated.tracks.iter().find(|t| t.id == "t1").unwrap();
        assert!(t1_after.clips.iter().all(|c| c.id != "old-cap-1"));
        assert_eq!(t1_after.clips.len(), 2);
    }

    #[tokio::test]
    async fn gfx_update_clip_preserves_transition_speed_and_audio_metadata() {
        use solaris_core_ir::{SpeedRampPreset, TransitionKind, TransitionSpec};

        let mut proj = Project::new_default("gfx_meta", AspectPreset::Vertical9x16);
        let pid = proj.id.clone();
        let expected_transition = TransitionSpec {
            kind: TransitionKind::Crossfade,
            duration_sec: 0.4,
        };
        let expected_audio = AudioSettings {
            gain_db: -4.5,
            fade_in_sec: 0.25,
            ..AudioSettings::default()
        };
        let g1 = proj.tracks.iter_mut().find(|t| t.id == "g1").unwrap();
        g1.clips.push(Clip {
            id: "gfx-meta-1".to_string(),
            label: "Card".to_string(),
            start_sec: 0.0,
            duration_sec: 3.0,
            source_in_sec: 0.0,
            transform: Transform2D {
                scale: 0.9,
                ..Transform2D::default()
            },
            audio: expected_audio.clone(),
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: None,
                    props: json!({ "title": "Before" }),
                    inline_html: Some(r#"<div id="card">Before</div>"#.to_string()),
                    motion_assertions: Vec::new(),
                },
            },
            transition_in: Some(expected_transition.clone()),
            playback_rate: Some(1.25),
            speed_ramp: Some(SpeedRampPreset::EaseOut),
        });
        let backend = ExecMockBackend {
            engine: RwLock::new(ProjectEngine::new(proj)),
            keyframes: Vec::new(),
            assets: Vec::new(),
        };

        execute_tool(
            &backend,
            "gfx.update_clip",
            json!({
                "project_id": pid,
                "clip_id": "gfx-meta-1",
                "props": { "title": "After" }
            }),
            CommandMeta::default(),
        )
        .await
        .expect("gfx.update_clip should succeed");

        let updated = backend.get_project(&pid).await.unwrap();
        let clip = updated
            .tracks
            .iter()
            .find(|t| t.id == "g1")
            .unwrap()
            .clips
            .iter()
            .find(|c| c.id == "gfx-meta-1")
            .unwrap();
        assert_eq!(clip.transform.scale, 0.9);
        assert_eq!(clip.transition_in, Some(expected_transition));
        assert_eq!(clip.playback_rate, Some(1.25));
        assert_eq!(clip.speed_ramp, Some(SpeedRampPreset::EaseOut));
        assert_eq!(clip.audio, expected_audio);
    }
}
