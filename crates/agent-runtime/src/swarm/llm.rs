use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::Utc;
use futures_util::stream::{self, StreamExt};
use serde_json::json;
use solaris_core_ir::{
    AgentRole, BrandPlaybook, ClipKind, CommandMeta, LogEntry, LogLevel, Project, SavedCodeAsset,
    TrackKind,
};
use tokio_util::sync::CancellationToken;

use crate::backend::SolarisBackend;
use crate::error::AgentError;
use crate::openrouter::{
    ChatCompletionResponse, ChatMessage, ChatRequest, ContentPart, MediaUrlRef, MessageContent,
    OpenRouterClient, ProviderPreferences, ReasoningConfig, ToolCall, ToolDefinition, truncate_msg,
};
use crate::planner::CreativePlan;
use crate::skills::{get_skill_resource, skill_references_for_role, skills_for_role};
use crate::swarm::media_prep::{collect_document_excerpts, prepare_director_media};
use crate::swarm::speech::narration_expected;
use crate::swarm::{DirectorPlan, SceneSpec, SwarmRunMode, has_broll_candidates};
use crate::tools::{
    ToolOutput, execute_tool, is_mutating_tool, is_read_only_tool, normalize_tool_name,
    tools_for_refinement, tools_for_role,
};

const MAX_LLM_VIDEO_PROXY_BYTES: usize = 4 * 1024 * 1024;
pub(crate) const DIRECTOR_MAX_TOKENS_INITIAL: u32 = 4096;
pub(crate) const DIRECTOR_MAX_TOKENS_RETRY: u32 = 8192;
const WORKER_MAX_TOKENS: u32 = 16384;
const SCENE_WORKER_MAX_TOKENS: u32 = 10240;
const MAX_RETAINED_IMAGE_TURNS: usize = 2;
const MAX_RETAINED_IMAGES_TOTAL: usize = 6;
const DEFAULT_READ_ONLY_TOOL_CONCURRENCY: usize = 4;
const CAPTURED_FRAMES_PROMPT: &str =
    "Captured frame(s) from your tool call above for visual inspection:";
const EVICTED_IMAGE_PLACEHOLDER: &str = "[Earlier captured frame omitted to keep context compact]";
const ALLOWED_SCENE_TOOLS: &[&str] = &[
    "gfx.place",
    "gfx.update_clip",
    "gfx.lint_html",
    "brand.get_playbook",
];

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_swarm_log(
    backend: &dyn SolarisBackend,
    level: LogLevel,
    source: &str,
    project_id: &str,
    run_id: &str,
    agent_id: Option<&str>,
    message: impl Into<String>,
    details: Option<String>,
) {
    backend.emit_log(LogEntry {
        id: uuid::Uuid::new_v4().to_string(),
        timestamp: Utc::now(),
        level,
        source: source.to_string(),
        project_id: Some(project_id.to_string()),
        run_id: Some(run_id.to_string()),
        agent_id: agent_id.map(str::to_string),
        message: message.into(),
        details,
    });
}

fn dedupe_model_candidates(primary: &str, fallbacks: &[String]) -> Vec<String> {
    let mut ordered = vec![primary.to_string()];
    for fb in fallbacks {
        if !ordered.iter().any(|x| x == fb) {
            ordered.push(fb.clone());
        }
    }
    ordered
}

pub(crate) fn route_models(
    primary: &str,
    fallbacks: &[String],
) -> (Option<String>, Option<Vec<String>>) {
    let ordered = dedupe_model_candidates(primary, fallbacks);
    if ordered.len() > 1 {
        (None, Some(ordered))
    } else {
        (Some(primary.to_string()), None)
    }
}

fn is_recoverable_truncation_error(err: &AgentError) -> bool {
    matches!(err, AgentError::StreamError(msg) if {
        let lower = msg.to_ascii_lowercase();
        lower.contains("truncated")
            || lower.contains("invalid json")
            || lower.contains("missing function name")
    })
}

fn select_pulse_anchor<S: AsRef<str>>(anchors: &[S], step: usize) -> Option<&str> {
    (!anchors.is_empty()).then(|| anchors[step % anchors.len()].as_ref())
}

#[allow(clippy::too_many_arguments)]
async fn stream_chat_with_cursor_pulse(
    openrouter: &OpenRouterClient,
    req: &ChatRequest,
    cancel: &CancellationToken,
    backend: &Arc<dyn SolarisBackend>,
    project_id: &str,
    agent_id: &str,
    role: AgentRole,
    anchors: &[&str],
    label: &str,
    interval_ms: u64,
) -> Result<ChatCompletionResponse, AgentError> {
    let last_pulse_ms = Arc::new(AtomicU64::new(0));
    let pulse_step = Arc::new(AtomicU32::new(0));
    let (b, pid, aid, lbl) = (
        backend.clone(),
        project_id.to_string(),
        agent_id.to_string(),
        label.to_string(),
    );
    let anchors: Vec<String> = anchors.iter().map(|a| (*a).to_string()).collect();

    openrouter
        .chat_stream(req, Some(cancel), |_| {
            let now = now_epoch_ms();
            let prev = last_pulse_ms.load(Ordering::Relaxed);
            if now.saturating_sub(prev) >= interval_ms
                && last_pulse_ms
                    .compare_exchange(prev, now, Ordering::Relaxed, Ordering::Relaxed)
                    .is_ok()
                && let Some(anchor) = select_pulse_anchor(
                    &anchors,
                    pulse_step.fetch_add(1, Ordering::Relaxed) as usize,
                )
            {
                let (b, pid, aid, anc, lbl) = (
                    b.clone(),
                    pid.clone(),
                    aid.clone(),
                    anchor.to_string(),
                    lbl.clone(),
                );
                tokio::spawn(async move {
                    let _ = b.emit_cursor_pulse(&pid, &aid, role, &anc, &lbl).await;
                });
            }
        })
        .await
}

fn brand_context_json(brand: &BrandPlaybook) -> serde_json::Value {
    let ref_notes: Vec<serde_json::Value> = brand
        .reference_media
        .iter()
        .map(|r| {
            json!({
                "id": r.id,
                "name": r.name,
                "kind": r.kind,
                "notes": r.notes,
            })
        })
        .collect();
    json!({
        "id": brand.id,
        "name": brand.name,
        "tokens": brand.tokens,
        "lock_brand_palette": brand.lock_brand_palette,
        "brand_md": brand.brand_md.chars().take(2400).collect::<String>(),
        "pacing_rules": brand.pacing_rules,
        "default_lut": brand.default_lut,
        "reference_media": ref_notes,
    })
}

fn strip_reasoning_details(messages: &mut [ChatMessage]) {
    for msg in messages {
        if msg.role == "assistant" {
            msg.reasoning_details = None;
        }
    }
}

fn captured_images_user_message(captured_images: Vec<String>) -> ChatMessage {
    let mut img_parts = vec![ContentPart::text(CAPTURED_FRAMES_PROMPT)];
    img_parts.extend(
        captured_images
            .into_iter()
            .take(MAX_RETAINED_IMAGES_TOTAL)
            .map(|b64| ContentPart::ImageUrl {
                image_url: MediaUrlRef {
                    url: format!("data:image/png;base64,{b64}"),
                },
            }),
    );
    ChatMessage::user_parts(img_parts)
}

fn is_captured_frame_message(parts: &[ContentPart]) -> bool {
    matches!(
        parts.first(),
        Some(ContentPart::Text { text, .. }) if text == CAPTURED_FRAMES_PROMPT
    ) && parts
        .iter()
        .any(|part| matches!(part, ContentPart::ImageUrl { .. }))
}

fn prune_captured_images(messages: &mut [ChatMessage]) {
    prune_captured_images_with_limits(
        messages,
        MAX_RETAINED_IMAGE_TURNS,
        MAX_RETAINED_IMAGES_TOTAL,
    );
}

fn prune_captured_images_with_limits(
    messages: &mut [ChatMessage],
    max_retained_turns: usize,
    max_retained_images: usize,
) {
    let Some(turn_messages) = messages.get_mut(2..) else {
        return;
    };
    let mut retained_turns = 0usize;
    let mut remaining_images = max_retained_images;

    for msg in turn_messages.iter_mut().rev() {
        if msg.role != "user" {
            continue;
        }
        let Some(MessageContent::Parts(parts)) = msg.content.as_mut() else {
            continue;
        };
        if !is_captured_frame_message(parts) {
            continue;
        }

        let keep_in_turn = if retained_turns < max_retained_turns && remaining_images > 0 {
            retained_turns += 1;
            remaining_images
        } else {
            0
        };

        let mut kept_here = 0usize;
        for part in parts.iter_mut() {
            if matches!(part, ContentPart::ImageUrl { .. }) {
                if kept_here < keep_in_turn {
                    kept_here += 1;
                    remaining_images -= 1;
                } else {
                    *part = ContentPart::text(EVICTED_IMAGE_PLACEHOLDER);
                }
            }
        }
    }
}

fn push_coaching_user_message(messages: &mut Vec<ChatMessage>, coaching: impl Into<String>) {
    if messages.last().is_some_and(|m| m.role == "user") {
        messages.push(ChatMessage {
            role: "assistant".to_string(),
            content: Some(MessageContent::Text(
                "Understood; retrying with a smaller, valid payload.".to_string(),
            )),
            tool_calls: None,
            tool_call_id: None,
            reasoning_details: None,
        });
    }
    messages.push(ChatMessage::user_text(coaching));
}

fn worker_tools(role: AgentRole, mode: SwarmRunMode) -> Vec<ToolDefinition> {
    match mode {
        SwarmRunMode::Refine => tools_for_refinement(role),
        SwarmRunMode::Auto | SwarmRunMode::Generate => tools_for_role(role),
    }
}

fn validate_worker_tool_scope(
    role: AgentRole,
    tool_name: &str,
    args: &serde_json::Value,
    allowed_tracks: &[&str],
    mode: SwarmRunMode,
) -> Result<(), String> {
    let norm = normalize_tool_name(tool_name.trim());

    // Strict role allowlist enforcement matching `worker_tools(role, mode)`
    let role_allowed = worker_tools(role, mode)
        .into_iter()
        .any(|def| normalize_tool_name(&def.function.name) == norm);
    if !role_allowed {
        return Err(format!(
            "role {role:?} is not permitted to invoke tool '{norm}'"
        ));
    }

    // Track-level scope enforcement for mutating timeline/audio/color tools
    let opt_track = args
        .get("track_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let ensure_track = |tid: &str| {
        if !allowed_tracks.contains(&tid) {
            return Err(format!(
                "specialist {role:?} may not mutate track '{tid}' (allowed: {allowed_tracks:?})"
            ));
        }
        Ok(())
    };
    match norm {
        "gfx.place" => ensure_track(opt_track.unwrap_or("g1"))?,
        "gfx.update_clip" => {
            if let Some(tid) = opt_track {
                ensure_track(tid)?;
            } else if !allowed_tracks
                .iter()
                .any(|t| matches!(*t, "g1" | "t2" | "t1"))
            {
                return Err(format!(
                    "specialist {role:?} may not mutate GFX overlay tracks (allowed: {allowed_tracks:?})"
                ));
            }
        }
        "captions.update_clip"
        | "captions.set_style"
        | "captions.place_script"
        | "captions.generate_from_transcript" => ensure_track(opt_track.unwrap_or("t1"))?,
        "color.place_grade_clip" => ensure_track("fx")?,
        _ => {}
    }
    if is_mutating_tool(norm)
        && let Some(tid) = opt_track
    {
        let permitted = match (role, norm) {
            // Mix owns a2 for placing music, and may tune audio gain/fades on a1/v1 speech
            (AgentRole::Mix, "audio.set_mix") => matches!(tid, "a2" | "a1" | "v1"),
            _ => allowed_tracks.contains(&tid),
        };
        if !permitted {
            return Err(format!(
                "specialist {role:?} may not mutate track '{tid}' (allowed: {allowed_tracks:?})"
            ));
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn build_openrouter_director_plan(
    backend: &Arc<dyn SolarisBackend>,
    openrouter: &OpenRouterClient,
    model: &str,
    fallbacks: &[String],
    video_fallbacks: &[String],
    audio_fallbacks: &[String],
    supports_native_video: bool,
    supports_native_audio: bool,
    supports_json_mode: bool,
    director_supports_reasoning: bool,
    programmatic_visuals: bool,
    inferred_duration_sec: f64,
    run_id: &str,
    project: &Project,
    brand: &BrandPlaybook,
    assets: &[SavedCodeAsset],
    prompt: &str,
    approved_plan: Option<&CreativePlan>,
    prefetched_documents: Option<&[serde_json::Value]>,
    cancel: &CancellationToken,
) -> Result<(DirectorPlan, Arc<[serde_json::Value]>), AgentError> {
    if cancel.is_cancelled() {
        return Err(AgentError::Cancelled);
    }

    let mut skill_sections: Vec<String> = skills_for_role(AgentRole::Director)
        .into_iter()
        .map(|s| format!("## {}\n{}", s.name, s.content))
        .collect();
    for r in skill_references_for_role(AgentRole::Director) {
        skill_sections.push(format!(
            "## {}/{}\n{}",
            r.skill_name, r.relative_path, r.content
        ));
    }
    let skill_text = skill_sections.join("\n\n");

    let media_summary = crate::media_summary::summarize_media_pool(
        &project.media_pool,
        crate::media_summary::MediaSummaryPreset::Director,
    );

    let prepared = prepare_director_media(
        backend.as_ref(),
        project,
        supports_native_video,
        supports_native_audio,
        MAX_LLM_VIDEO_PROXY_BYTES,
        prefetched_documents,
        cancel,
    )
    .await?;
    let shared_documents = prepared.attached_documents;

    let asset_names: Vec<String> = assets
        .iter()
        .map(|a| format!("{} ({})", a.id, a.name))
        .collect();

    let has_captions = narration_expected(project);
    let captions_rule = if has_captions {
        "Captions: transcribed narration is present, so plan spoken captions on T1 from its transcript (captions_notes: preset such as `editorial_serif`/`minimal`/`karaoke`/`mono_caps`/`neon_glow` and timing only). Reserve T2 (`titles`) for optional kinetic editorial titles above G1/T1."
    } else {
        "Captions: NO narration with a transcript was detected, so plan no T1 captions and set `captions_notes` to \"No captions: no narration detected\" (kinetic editorial titles may still use T2 if desired)."
    };
    let portrait_band_note = if has_captions {
        "contained cleanly inside `6vh..62vh` for 9:16 so `64vh..76vh` stays clear for T1 captions, with layered ambient glow/grid across 100vh"
    } else {
        "balanced across the full `8vh..84vh` safe stage for 9:16 (NO T1 captions are present, so fill upper, middle hero, and lower anchor zones evenly with zero bottom-half black void)"
    };
    let mode_guidance = if programmatic_visuals {
        format!(
            "PRODUCTION MODE: PROGRAMMATIC ZERO-ASSET VIDEO (no footage/images imported). \
             Solaris will synthesize the ENTIRE {:.1}s video in PARALLEL using dedicated scene micro-agents on G1. \
             {captions_rule} \
             Do NOT invent fake media_ids or ask for imported footage, and NEVER put internal asset IDs (like `progress-bar-solar`) into visible text specs. \
             Always plan layouts strictly for the active `canvas` aspect ratio set in the Studio UI (even if the user prompt text mentions another ratio). \
             In `art_direction`, define ONE unified visual world shared by all scenes — explicitly locking ONE `header_alignment` (`center` or `left`, never mixing centered and left-aligned headers across scenes!), shared eyebrow/subtitle styling, palette rules (strictly enforcing `brand.tokens` when `brand.lock_brand_palette` is true; otherwise honoring explicit prompt hex colors), rich full-height layered radial glow + subtle architectural atmosphere across 100vh so lower regions are never pitch-black, bold editorial typography, symmetrically centered bespoke SVG visuals with clean HTML Flex/Grid labels, varied scene-to-scene layouts, crisp non-blurred elements, and consistent icons. NEVER specify scene/step counters (`01 / 06`, `1/5`, `ETAPA 02`, `STEP 2`) or bottom loading/progress bars unless the user explicitly requested them. \
             In `scenes`, output 5 to 7 contiguous scene objects covering 0.0s to {:.1}s with ZERO gaps: \
             each object MUST have `scene_index` (1..N), `title`, `start_sec`, `duration_sec`, `visual_brief` (specific diagram/UI/visual focal point {portrait_band_note}), `motion_cue` (fast headline entrance <= 0.35s + continuous living mid-scene motion through scene end so no scene freezes for >2s, NO fade-to-black before scene end), and `narration` (natural punchy voiceover line that complements the on-screen graphic rather than repeating the headline verbatim). \
             Keep the brief summary in `gfx_notes`. \
             Set `spine_notes`, `broll_notes`, `grade_notes`, and `mix_notes` to brief 1-line notes (\"Programmatic G1/T2/T1 mode\"). \
             Set `burned_in_subtitles` to `false`, `burned_in_subtitle_region` to \"none\", `subject_safe_regions` to \"\", and `footage_palette` to [].",
            inferred_duration_sec, inferred_duration_sec
        )
    } else {
        let has_broll = has_broll_candidates(project);
        let broll_rule = if has_broll {
            "Plan V2 B-roll/still cutaways grounded in the secondary visual assets in media_pool."
        } else {
            "No secondary B-roll/still media exists in media_pool: set `broll_notes` to \"No B-roll/still candidates: V2 stays empty\" and do NOT invent B-roll inserts."
        };
        let palette_rule = if brand.lock_brand_palette {
            "Because `brand.lock_brand_palette` is true, populate `footage_palette` with 3-5 harmonious `#RRGGBB` hex colors derived from `brand.tokens`."
        } else {
            "Populate `footage_palette` with 3-5 harmonious `#RRGGBB` hex colors sampled directly from the scene's lighting, wardrobe, and environment."
        };
        format!(
            "PRODUCTION MODE: FOOTAGE EDIT. Visually inspect ALL attached video proxies, extracted keyframes, and images before planning edits, color grade, captions, GFX (G1 transparent overlays + optional T2 kinetic titles), and audio mix grounded in the supplied media_pool. {broll_rule} {captions_rule} \
             CUTTING DISCIPLINE: ONLY plan A-roll cuts, silence removal, trims, or punch-in zooms in `spine_notes` when the user's prompt explicitly asks to cut, trim, remove silences/pauses, tighten pacing, shorten, or make jump cuts. If the user did NOT ask for cuts (e.g., they asked for captions, color grade, graphics, titles, or audio mix), instruct Razor in `spine_notes` to place the full A-roll clip intact from 0.0s at scale 1.0 with ZERO splits, trims, or silence cuts. \
             Populate these visual-inspection fields accurately: \
             - `burned_in_subtitles`: boolean — `true` if raw baked-in/hardcoded captions or subtitles are already visible in the source video frames, otherwise `false`. When `true`, inspect the visible burned-in captions in video frames to verify proper-noun spellings (people, pets, songs) rather than trusting raw STT phonetic guesses. \
             - `burned_in_subtitle_region`: \"bottom-center\", \"bottom\", or \"none\" describing where any raw burned-in subtitles appear. \
             - `subject_safe_regions`: concise spatial description of where subjects' eyes/faces/hands/microphones sit vs. clear headroom and perimeter safe slots, explicitly noting per-shot framing shifts (`wide` vs `close-up`) across timestamps (e.g., \"0-4s wide: clear headroom 6vh..24vh; 4-8s close-up: face fills 18vh..72vh; upper-right corner stays clear\"). In `gfx_notes`, instruct Gfx to snap floating `G1`/`T2` overlay out-points cleanly before shot cuts (`V1` cuts / `scene_cuts`). \
             - `footage_palette`: {palette_rule} \
             Set `scenes` to []."
        )
    };

    let approved_guidance = if approved_plan.is_some() {
        "\nIMPORTANT: The user already reviewed and approved `approved_creative_plan` in the input JSON. Follow its creative direction, approach, style_notes, target_duration_sec, and scene/beat structure faithfully."
    } else {
        ""
    };
    let sys = format!(
        "You are Solaris Director. Output ONLY a single compact, valid raw JSON object (no markdown fences, no commentary) matching:\n\
         {{\"hook_summary\": string, \"target_duration_sec\": number, \"art_direction\": string, \
         \"spine_notes\": string, \"broll_notes\": string, \"grade_notes\": string, \
         \"captions_notes\": string, \"gfx_notes\": string, \"mix_notes\": string, \
         \"burned_in_subtitles\": boolean, \"burned_in_subtitle_region\": string, \
         \"subject_safe_regions\": string, \"footage_palette\": [string], \
         \"scenes\": [{{\"scene_index\": number, \"title\": string, \"start_sec\": number, \"duration_sec\": number, \"visual_brief\": string, \"motion_cue\": string, \"narration\": string}}]}}.\n\
         Keep every field crisp and high-signal so the JSON always terminates cleanly.\n\
         {mode_guidance}{approved_guidance}\n\n{skill_text}"
    );
    let user_json = json!({
        "prompt": prompt,
        "approved_creative_plan": approved_plan,
        "production_mode": if programmatic_visuals { "programmatic_zero_asset" } else { "footage_edit" },
        "suggested_duration_sec": inferred_duration_sec,
        "canvas": project.canvas,
        "brand": brand_context_json(brand),
        "media_pool": media_summary,
        "attached_documents": shared_documents.as_ref(),
        "saved_gfx_assets": asset_names,
    })
    .to_string();

    let mut parts = vec![ContentPart::text(user_json)];
    parts.extend(prepared.video_parts);
    parts.extend(prepared.image_parts);
    if let Some(audio_part) = prepared.audio_part {
        parts.push(audio_part);
    }
    let attached_native_video = prepared.attached_native_video;
    let attached_native_audio = prepared.attached_native_audio;

    let user_msg = if parts.len() > 1 {
        ChatMessage::user_parts(parts)
    } else if let Some(ContentPart::Text { text, .. }) = parts.into_iter().next() {
        ChatMessage::user_text(text)
    } else {
        ChatMessage::user_text(String::new())
    };

    let active_fallbacks: &[String] = if attached_native_video {
        video_fallbacks
    } else if attached_native_audio {
        audio_fallbacks
    } else {
        fallbacks
    };
    let require_params = (attached_native_video || attached_native_audio).then_some(true);

    let (req_model, req_models) = route_models(model, active_fallbacks);
    let mut messages = vec![ChatMessage::system_cached(sys), user_msg];

    for attempt in 1..=2usize {
        if cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        let max_tokens = if attempt == 1 {
            DIRECTOR_MAX_TOKENS_INITIAL
        } else {
            DIRECTOR_MAX_TOKENS_RETRY
        };
        let use_json_format = attempt == 1 && supports_json_mode;

        emit_swarm_log(
            backend.as_ref(),
            LogLevel::Info,
            "openrouter",
            &project.id,
            run_id,
            Some("director-01"),
            format!(
                "Director planning request (attempt {attempt}/2, model={model}, max_tokens={max_tokens}, json_mode={use_json_format})"
            ),
            None,
        );

        let req = ChatRequest {
            model: req_model.clone(),
            models: req_models.clone(),
            messages: messages.clone(),
            session_id: Some(format!("solaris-dir-{}", project.id)),
            provider: Some(ProviderPreferences {
                allow_fallbacks: Some(true),
                require_parameters: require_params,
                ..ProviderPreferences::default()
            }),
            reasoning: director_supports_reasoning.then(|| ReasoningConfig {
                effort: Some("low".to_string()),
                ..ReasoningConfig::default()
            }),
            max_tokens: Some(max_tokens),
            temperature: Some(if attempt == 1 { 0.2 } else { 0.1 }),
            response_format: use_json_format.then(|| json!({ "type": "json_object" })),
            ..ChatRequest::default()
        };

        let dir_anchors = if programmatic_visuals {
            [
                "timeline.track.g1",
                "timeline.track.t2",
                "timeline.track.t1",
                "effects.library",
            ]
        } else {
            [
                "media.pool",
                "timeline.track.v1",
                "color.inspector",
                "timeline.track.t2",
            ]
        };
        let dir_label = if programmatic_visuals {
            "storyboarding scenes"
        } else {
            "planning edit cuts"
        };
        let resp = match stream_chat_with_cursor_pulse(
            openrouter,
            &req,
            cancel,
            backend,
            &project.id,
            "director-01",
            AgentRole::Director,
            &dir_anchors,
            dir_label,
            520,
        )
        .await
        {
            Ok(r) => r,
            Err(err) => {
                emit_swarm_log(
                    backend.as_ref(),
                    LogLevel::Error,
                    "openrouter",
                    &project.id,
                    run_id,
                    Some("director-01"),
                    format!("Director OpenRouter call failed on attempt {attempt}: {err}"),
                    Some(format!("model={model}, fallbacks={active_fallbacks:?}")),
                );
                return Err(err);
            }
        };

        let served_model = resp.model.as_deref().unwrap_or(model).to_string();
        let finish_reason = resp.finish_reason().unwrap_or("unknown").to_string();
        let usage = resp.usage_summary();
        let text = resp
            .choices
            .first()
            .and_then(|c| c.message.content.as_ref())
            .map(|c| c.as_text())
            .unwrap_or_default();

        let cleaned = strip_json_fence(&text);
        match parse_director_plan(cleaned, inferred_duration_sec) {
            Ok(plan) => {
                emit_swarm_log(
                    backend.as_ref(),
                    LogLevel::Info,
                    "openrouter",
                    &project.id,
                    run_id,
                    Some("director-01"),
                    format!(
                        "Director plan ready ({served_model}, finish={finish_reason}, {usage}, target={:.1}s)",
                        plan.target_duration_sec
                    ),
                    Some(format!(
                        "hook: {}\ngfx_notes: {}\ncaptions_notes: {}",
                        plan.hook_summary, plan.gfx_notes, plan.captions_notes
                    )),
                );
                return Ok((plan, shared_documents));
            }
            Err(parse_err) => {
                let is_truncated = finish_reason == "length";
                let diagnostic = format!(
                    "model={served_model}\nfinish_reason={finish_reason}\nusage={usage}\nparse_error={parse_err}\nraw_len={} chars\nraw_output:\n{}",
                    cleaned.chars().count(),
                    cleaned.chars().take(6000).collect::<String>()
                );
                if attempt == 1 {
                    emit_swarm_log(
                        backend.as_ref(),
                        LogLevel::Warn,
                        "openrouter",
                        &project.id,
                        run_id,
                        Some("director-01"),
                        format!(
                            "Director returned {} JSON on attempt 1 ({served_model}, finish={finish_reason}, {usage}); retrying with max_tokens={DIRECTOR_MAX_TOKENS_RETRY}",
                            if is_truncated {
                                "truncated"
                            } else {
                                "malformed"
                            }
                        ),
                        Some(diagnostic),
                    );
                    let prev_assistant = if text.trim().is_empty() {
                        "{".to_string()
                    } else {
                        text.chars().take(1200).collect::<String>()
                    };
                    messages.push(ChatMessage {
                        role: "assistant".to_string(),
                        content: Some(MessageContent::Text(prev_assistant)),
                        tool_calls: None,
                        tool_call_id: None,
                        reasoning_details: None,
                    });
                    let retry_prompt = if programmatic_visuals {
                        format!(
                            "Your previous JSON output failed to parse ({parse_err}; finish_reason={finish_reason}). \
                             Output ONLY a single compact, valid, complete raw JSON object (no markdown fences) with keys: \
                             hook_summary, target_duration_sec, art_direction, spine_notes, broll_notes, grade_notes, \
                             captions_notes, gfx_notes, mix_notes, burned_in_subtitles, burned_in_subtitle_region, \
                             subject_safe_regions, footage_palette, and scenes. \
                             REQUIRED for programmatic mode: include `art_direction` (1-2 crisp sentences) AND a compact `scenes` array \
                             of 5-7 contiguous objects covering 0.0 to {inferred_duration_sec:.1}s with keys \
                             `scene_index`, `title`, `start_sec`, `duration_sec`, `visual_brief`, `motion_cue`, `narration` \
                             (keep every string under 25 words so the JSON terminates cleanly)."
                        )
                    } else {
                        format!(
                            "Your previous JSON output failed to parse ({parse_err}; finish_reason={finish_reason}). \
                             Output ONLY a single compact, valid, complete raw JSON object with keys: \
                             hook_summary, target_duration_sec, art_direction, spine_notes, broll_notes, grade_notes, \
                             captions_notes, gfx_notes, mix_notes, burned_in_subtitles, burned_in_subtitle_region, \
                             subject_safe_regions, footage_palette, scenes ([]). \
                             Keep every string short (1-2 sentences, total JSON under 280 words) and do NOT wrap in markdown code fences."
                        )
                    };
                    messages.push(ChatMessage::user_text(retry_prompt));
                    continue;
                }

                emit_swarm_log(
                    backend.as_ref(),
                    LogLevel::Error,
                    "openrouter",
                    &project.id,
                    run_id,
                    Some("director-01"),
                    format!(
                        "Director returned malformed plan JSON after retry ({served_model}, finish={finish_reason}, {usage}): {parse_err}"
                    ),
                    Some(diagnostic),
                );
                return Err(AgentError::Serialization(format!(
                    "Director returned malformed plan JSON ({served_model}, finish={finish_reason}, {usage}): {parse_err} (raw: {})",
                    truncate_msg(cleaned)
                )));
            }
        }
    }

    Err(AgentError::Serialization(
        "Director failed to produce a valid plan JSON".to_string(),
    ))
}

pub(crate) fn parse_director_plan(
    cleaned: &str,
    fallback_duration_sec: f64,
) -> Result<DirectorPlan, serde_json::Error> {
    let mut plan = serde_json::from_str::<DirectorPlan>(cleaned)?;
    if !plan.target_duration_sec.is_finite() || plan.target_duration_sec < 2.0 {
        plan.target_duration_sec = fallback_duration_sec;
    } else {
        plan.target_duration_sec = plan.target_duration_sec.clamp(3.0, 180.0);
    }
    Ok(plan)
}

pub(crate) fn strip_json_fence(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(fence_start) = trimmed.find("```json") {
        let after = &trimmed[fence_start + "```json".len()..];
        if let Some(fence_end) = after.find("```") {
            return after[..fence_end].trim();
        }
        return after.trim();
    }
    if let Some(fence_start) = trimmed.find("```") {
        let after = &trimmed[fence_start + 3..];
        let body = if let Some(nl) = after.find('\n') {
            &after[nl + 1..]
        } else {
            after
        };
        if let Some(fence_end) = body.find("```") {
            return body[..fence_end].trim();
        }
        return body.trim();
    }
    if let (Some(obj_start), Some(obj_end)) = (trimmed.find('{'), trimmed.rfind('}'))
        && obj_end >= obj_start
    {
        return &trimmed[obj_start..=obj_end];
    }
    trimmed
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn default_anchor_for_role(role: AgentRole, allowed_tracks: &[&str]) -> String {
    match role {
        AgentRole::Grade => "color.inspector".to_string(),
        AgentRole::Caps => "timeline.track.t1".to_string(),
        AgentRole::Gfx => "timeline.track.g1".to_string(),
        AgentRole::Mix => "timeline.track.a2".to_string(),
        AgentRole::BRoll => "timeline.track.v2".to_string(),
        AgentRole::Razor => "timeline.track.v1".to_string(),
        AgentRole::Inspector => "program.stage".to_string(),
        _ => allowed_tracks
            .first()
            .map(|t| format!("timeline.track.{t}"))
            .unwrap_or_else(|| "timeline".to_string()),
    }
}

fn anchor_for_tool_call(
    role: AgentRole,
    tool_name: &str,
    args: &serde_json::Value,
    fallback_anchor: &str,
) -> String {
    let norm = normalize_tool_name(tool_name);
    match norm {
        "gfx.place" | "gfx.update_clip" => {
            let tid = args
                .get("track_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("g1");
            if let Some(s) = args.get("start_sec").and_then(|v| v.as_f64())
                && s.is_finite()
                && s >= 0.0
            {
                return format!("timeline.track.{tid}@{s:.2}");
            }
            format!("timeline.track.{tid}")
        }
        "timeline.place_clip" => {
            let tid = args
                .get("track_id")
                .and_then(|v| v.as_str())
                .unwrap_or("v1");
            if let Some(s) = args.get("start_sec").and_then(|v| v.as_f64())
                && s.is_finite()
                && s >= 0.0
            {
                return format!("timeline.track.{tid}@{s:.2}");
            }
            format!("timeline.track.{tid}")
        }
        "timeline.split_clip" => {
            let tid = args
                .get("track_id")
                .and_then(|v| v.as_str())
                .unwrap_or("v1");
            if let Some(s) = args.get("split_at_timeline_sec").and_then(|v| v.as_f64())
                && s.is_finite()
                && s >= 0.0
            {
                return format!("timeline.track.{tid}@{s:.2}");
            }
            format!("timeline.track.{tid}")
        }
        "captions.place_script" => {
            let tid = args
                .get("track_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("t1");
            if let Some(s) = args
                .get("segments")
                .and_then(|v| v.as_array())
                .and_then(|a| a.first())
                .and_then(|seg| seg.get("start_sec"))
                .and_then(|v| v.as_f64())
                && s.is_finite()
                && s >= 0.0
            {
                return format!("timeline.track.{tid}@{s:.2}");
            }
            format!("timeline.track.{tid}")
        }
        "captions.generate_from_transcript" | "captions.set_style" | "captions.update_clip" => {
            let tid = args
                .get("track_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("t1");
            format!("timeline.track.{tid}")
        }
        "color.set_grade" | "color.apply_lut" => "color.inspector".to_string(),
        "audio.set_mix" | "audio.normalize_lufs" => "audio.mixer".to_string(),
        "assets.save" | "assets.search" => "effects.library".to_string(),
        _ => {
            let _ = role;
            fallback_anchor.to_string()
        }
    }
}

struct WorkerLoopConfig<'a> {
    backend: &'a Arc<dyn SolarisBackend>,
    openrouter: &'a OpenRouterClient,
    model: &'a str,
    fallbacks: &'a [String],
    low_reasoning: bool,
    run_id: &'a str,
    project_id: &'a str,
    agent_id: &'a str,
    role: AgentRole,
    allowed_tracks: &'a [&'a str],
    mode: SwarmRunMode,
    base_anchor: String,
    max_turns: usize,
    tools: Vec<ToolDefinition>,
    meta: CommandMeta,
    cancel: &'a CancellationToken,
    ops_counter: &'a Arc<AtomicU32>,
}

enum WorkerPolicy<'a> {
    Specialist {
        programmatic_visuals: bool,
        target_duration_sec: f64,
        coverage_nudges: u8,
    },
    Scene {
        clip_id: String,
        scene: &'a SceneSpec,
        placed_scene: bool,
        preflight_needs_fix: bool,
        preflight_fixes_attempted: u8,
    },
}

impl WorkerPolicy<'_> {
    fn truncation_recovery(
        &self,
        agent_id: &str,
        role: AgentRole,
        turn: usize,
        prev: &str,
        next: &str,
    ) -> (String, &'static str) {
        match self {
            Self::Specialist { .. } => (
                format!(
                    "Specialist '{agent_id}' tool call truncated on turn {} ({prev}); recovering on {next} with smaller per-turn calls",
                    turn + 1
                ),
                if role == AgentRole::Gfx {
                    "Your previous tool call was truncated mid-JSON because the payload was too large. Emit ONLY 1 compact scene per turn by calling `gfx_place` directly (do NOT call `gfx_lint_html` first — `gfx_place` already lints HTML automatically). Keep each scene's `inline_html` concise (~2-4 KB) and continue placing scenes until the full timeline is covered."
                } else {
                    "Your previous tool call was truncated or had invalid JSON arguments. Emit 1 smaller, valid JSON tool call per turn and continue."
                },
            ),
            Self::Scene { .. } => (
                format!(
                    "Scene worker '{agent_id}' truncated on turn {}; retrying on {next}",
                    turn + 1
                ),
                "Your previous `gfx_place` JSON was truncated. Emit a cleaner, tighter ~2.5 KB `inline_html` scene directly via `gfx_place`.",
            ),
        }
    }

    async fn on_empty_tool_calls(
        &mut self,
        cfg: &WorkerLoopConfig<'_>,
        turn: usize,
    ) -> Option<String> {
        if turn + 1 >= cfg.max_turns {
            return None;
        }
        match self {
            Self::Specialist {
                programmatic_visuals: true,
                target_duration_sec,
                coverage_nudges,
            } if cfg.role == AgentRole::Gfx && *coverage_nudges < 1 => {
                let latest = cfg.backend.get_project(cfg.project_id).await.ok()?;
                let (clips, covered) = measure_track_coverage(&latest, "g1", *target_duration_sec);
                if clips == 0 || covered < *target_duration_sec * 0.75 {
                    *coverage_nudges += 1;
                    let msg = format!(
                        "{} paused early with {clips} scene(s) covering {covered:.1}s/{target_duration_sec:.1}s; nudging to complete G1",
                        cfg.agent_id
                    );
                    emit_swarm_log(
                        cfg.backend.as_ref(),
                        LogLevel::Warn,
                        "swarm",
                        cfg.project_id,
                        cfg.run_id,
                        Some(cfg.agent_id),
                        msg,
                        None,
                    );
                    return Some(format!(
                        "Track `g1` currently has {clips} clip(s) covering only {covered:.1}s of the required {target_duration_sec:.1}s. Call `gfx_place` directly (1-2 scenes per turn, concise ~2-4 KB full-canvas HTML/CSS/SVG/GSAP each) to cover the remaining timeline with ZERO black gaps."
                    ));
                }
                None
            }
            Self::Scene {
                clip_id,
                scene,
                placed_scene: false,
                ..
            } => Some(format!(
                "Call `gfx_place` now to place clip `{clip_id}` at `start_sec: {:.2}`, `duration_sec: {:.2}` on `g1`.",
                scene.start_sec, scene.duration_sec
            )),
            Self::Scene {
                clip_id,
                preflight_needs_fix: true,
                preflight_fixes_attempted,
                ..
            } if *preflight_fixes_attempted == 0 => {
                *preflight_fixes_attempted += 1;
                Some(format!(
                    "Inspector preflight reported Chromium DOM/motion defects on `{clip_id}`. Call `gfx_update_clip` now to fix those exact selectors before finishing."
                ))
            }
            _ => None,
        }
    }

    async fn on_mutating_tool_success(
        &mut self,
        cfg: &WorkerLoopConfig<'_>,
        raw_name: &str,
        anchor: &str,
        out: &ToolOutput,
    ) {
        let (pid, aid) = (cfg.project_id, cfg.agent_id);
        match self {
            Self::Specialist { .. } => {
                let label: String = out.text.chars().take(28).collect();
                let _ = cfg
                    .backend
                    .emit_cursor_pulse(pid, aid, cfg.role, anchor, &label)
                    .await;
            }
            Self::Scene {
                scene,
                placed_scene,
                preflight_needs_fix,
                preflight_fixes_attempted,
                ..
            } => {
                let norm = normalize_tool_name(raw_name.trim());
                if !matches!(norm, "gfx.place" | "gfx.update_clip") {
                    return;
                }
                *placed_scene = true;
                *preflight_needs_fix = !out
                    .structured
                    .get("preflight_passed")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let verb = if norm == "gfx.update_clip" {
                    *preflight_fixes_attempted = preflight_fixes_attempted.saturating_add(1);
                    "updated"
                } else {
                    "placed"
                };
                let label = format!("{verb} S{}", scene.scene_index);
                let _ = cfg
                    .backend
                    .emit_cursor_pulse(pid, aid, AgentRole::Gfx, anchor, &label)
                    .await;
                if scene.scene_index == 1 && norm == "gfx.place" {
                    let t = (scene.start_sec + scene.duration_sec * 0.35).max(0.4);
                    let _ = cfg
                        .backend
                        .emit_playhead_seek(pid, t, aid, AgentRole::Gfx)
                        .await;
                }
            }
        }
    }
}

struct ValidatedToolCall {
    index: usize,
    id: String,
    name: String,
    args: serde_json::Value,
    anchor: String,
    read_only: bool,
}

enum ToolExecutionSegment {
    ReadOnlyBatch(Vec<ValidatedToolCall>),
    Sequential(ValidatedToolCall),
}

struct ToolCallLog {
    level: LogLevel,
    message: String,
    details: Option<String>,
}

struct ToolCallOutcome {
    tool_call_id: String,
    reply_str: String,
    is_error: bool,
    log: Option<ToolCallLog>,
    captured_images: Vec<String>,
}

fn partition_tool_calls(validated: Vec<ValidatedToolCall>) -> Vec<ToolExecutionSegment> {
    let mut segments = Vec::new();
    let mut current_read_batch: Vec<ValidatedToolCall> = Vec::new();

    for call in validated {
        if call.read_only {
            current_read_batch.push(call);
        } else {
            if !current_read_batch.is_empty() {
                segments.push(ToolExecutionSegment::ReadOnlyBatch(std::mem::take(
                    &mut current_read_batch,
                )));
            }
            segments.push(ToolExecutionSegment::Sequential(call));
        }
    }

    if !current_read_batch.is_empty() {
        segments.push(ToolExecutionSegment::ReadOnlyBatch(current_read_batch));
    }

    segments
}

fn build_tool_outcome(
    tool_call_id: String,
    tool_name: &str,
    tool_res: Result<ToolOutput, AgentError>,
    is_specialist: bool,
) -> ToolCallOutcome {
    match tool_res {
        Ok(out) => {
            let captured_images = if is_specialist {
                out.all_images_base64()
                    .into_iter()
                    .map(str::to_string)
                    .collect()
            } else {
                Vec::new()
            };
            let log = Some(ToolCallLog {
                level: LogLevel::Info,
                message: format!("{tool_name}: {}", out.text),
                details: None,
            });
            let reply_str =
                json!({ "ok": true, "summary": out.text, "data": out.structured }).to_string();
            ToolCallOutcome {
                tool_call_id,
                reply_str,
                is_error: false,
                log,
                captured_images,
            }
        }
        Err(err) => ToolCallOutcome {
            tool_call_id,
            reply_str: json!({ "ok": false, "error": err.to_string() }).to_string(),
            is_error: true,
            log: Some(ToolCallLog {
                level: LogLevel::Warn,
                message: format!("Tool '{tool_name}' failed: {err}"),
                details: None,
            }),
            captured_images: Vec::new(),
        },
    }
}

async fn execute_worker_tool_calls(
    cfg: &WorkerLoopConfig<'_>,
    tool_calls: Vec<ToolCall>,
    messages: &mut Vec<ChatMessage>,
    policy: &mut WorkerPolicy<'_>,
    ops: &mut u32,
    tool_errors: &mut u32,
    read_only_concurrency: usize,
) -> Result<(), AgentError> {
    if cfg.cancel.is_cancelled() {
        return Err(AgentError::Cancelled);
    }

    let is_specialist = matches!(policy, WorkerPolicy::Specialist { .. });
    let concurrency = read_only_concurrency.max(1);
    let mut outcomes: Vec<Option<ToolCallOutcome>> = (0..tool_calls.len()).map(|_| None).collect();
    let mut validated_calls: Vec<ValidatedToolCall> = Vec::with_capacity(tool_calls.len());

    // Pre-validate every tool call in original order before dispatching any backend work.
    for (index, tc) in tool_calls.into_iter().enumerate() {
        let raw_args = tc.function.arguments.trim();
        let parsed: Result<serde_json::Value, _> = if raw_args.is_empty() {
            Ok(json!({}))
        } else {
            serde_json::from_str(raw_args)
        };
        let mut args = match parsed {
            Ok(v) => v,
            Err(e) => {
                let log = is_specialist.then(|| ToolCallLog {
                    level: LogLevel::Warn,
                    message: format!(
                        "Tool '{}' received malformed JSON args: {e}",
                        tc.function.name
                    ),
                    details: Some(truncate_msg(raw_args)),
                });
                let reply =
                    json!({ "ok": false, "error": format!("invalid tool JSON arguments: {e}") })
                        .to_string();
                outcomes[index] = Some(ToolCallOutcome {
                    tool_call_id: tc.id,
                    reply_str: reply,
                    is_error: true,
                    log,
                    captured_images: Vec::new(),
                });
                continue;
            }
        };

        if let WorkerPolicy::Scene { clip_id, scene, .. } = policy {
            let norm = normalize_tool_name(tc.function.name.trim());
            if !ALLOWED_SCENE_TOOLS.contains(&norm) {
                let err = format!(
                    "scene micro-agent '{}' is not permitted to invoke tool '{norm}'",
                    cfg.agent_id
                );
                outcomes[index] = Some(ToolCallOutcome {
                    tool_call_id: tc.id,
                    reply_str: json!({ "ok": false, "error": err }).to_string(),
                    is_error: true,
                    log: None,
                    captured_images: Vec::new(),
                });
                continue;
            }
            if matches!(norm, "gfx.place" | "gfx.update_clip") {
                normalize_programmatic_gfx_place_args(&mut args, clip_id, scene);
            }
        }

        if let Err(e) = validate_worker_tool_scope(
            cfg.role,
            &tc.function.name,
            &args,
            cfg.allowed_tracks,
            cfg.mode,
        ) {
            let log = is_specialist.then(|| ToolCallLog {
                level: LogLevel::Warn,
                message: format!("Blocked out-of-scope tool '{}': {e}", tc.function.name),
                details: None,
            });
            outcomes[index] = Some(ToolCallOutcome {
                tool_call_id: tc.id,
                reply_str: json!({ "ok": false, "error": e }).to_string(),
                is_error: true,
                log,
                captured_images: Vec::new(),
            });
            continue;
        }

        let anchor = anchor_for_tool_call(cfg.role, &tc.function.name, &args, &cfg.base_anchor);
        let read_only = is_read_only_tool(&tc.function.name);
        validated_calls.push(ValidatedToolCall {
            index,
            id: tc.id,
            name: tc.function.name,
            args,
            anchor,
            read_only,
        });
    }

    // Partition valid calls into contiguous read-only batches separated by sequential barriers.
    let segments = partition_tool_calls(validated_calls);

    for segment in segments {
        if cfg.cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        match segment {
            ToolExecutionSegment::ReadOnlyBatch(batch) => {
                let batch_stream = stream::iter(batch.into_iter().map(|call| {
                    let backend = cfg.backend.as_ref();
                    let meta = cfg.meta.clone();
                    async move {
                        let res = execute_tool(backend, &call.name, call.args, meta).await;
                        (call.index, call.id, call.name, res)
                    }
                }))
                .buffered(concurrency);

                let batch_results = tokio::select! {
                    biased;
                    _ = cfg.cancel.cancelled() => return Err(AgentError::Cancelled),
                    results = batch_stream.collect::<Vec<_>>() => results,
                };

                for (index, id, name, res) in batch_results {
                    outcomes[index] = Some(build_tool_outcome(id, &name, res, is_specialist));
                }
            }
            ToolExecutionSegment::Sequential(call) => {
                let tool_res = tokio::select! {
                    biased;
                    _ = cfg.cancel.cancelled() => return Err(AgentError::Cancelled),
                    r = execute_tool(cfg.backend.as_ref(), &call.name, call.args, cfg.meta.clone()) => r,
                };
                if let Ok(ref out) = tool_res
                    && is_mutating_tool(&call.name)
                {
                    *ops += 1;
                    cfg.ops_counter.fetch_add(1, Ordering::Relaxed);
                    policy
                        .on_mutating_tool_success(cfg, &call.name, &call.anchor, out)
                        .await;
                }
                outcomes[call.index] = Some(build_tool_outcome(
                    call.id,
                    &call.name,
                    tool_res,
                    is_specialist,
                ));
            }
        }
    }

    // Commit tool results, error counts, swarm logs, and captured images in exact original order.
    let mut captured_images: Vec<String> = Vec::new();
    for outcome in outcomes.into_iter().flatten() {
        if outcome.is_error {
            *tool_errors += 1;
        }
        if let Some(entry) = outcome.log {
            emit_swarm_log(
                cfg.backend.as_ref(),
                entry.level,
                "tool",
                cfg.project_id,
                cfg.run_id,
                Some(cfg.agent_id),
                entry.message,
                entry.details,
            );
        }
        captured_images.extend(outcome.captured_images);
        messages.push(ChatMessage::tool_result(
            outcome.tool_call_id,
            outcome.reply_str,
        ));
    }

    if !captured_images.is_empty() {
        messages.push(captured_images_user_message(captured_images));
        prune_captured_images(messages);
    }

    Ok(())
}

async fn run_worker_turn_loop(
    cfg: &WorkerLoopConfig<'_>,
    messages: &mut Vec<ChatMessage>,
    policy: &mut WorkerPolicy<'_>,
) -> Result<u32, AgentError> {
    let model_candidates = dedupe_model_candidates(cfg.model, cfg.fallbacks);
    let is_specialist = matches!(policy, WorkerPolicy::Specialist { .. });
    let (max_tokens, temperature) = if is_specialist {
        (WORKER_MAX_TOKENS, 0.2)
    } else {
        (SCENE_WORKER_MAX_TOKENS, 0.25)
    };
    let log = |level, src, msg: String, details| {
        emit_swarm_log(
            cfg.backend.as_ref(),
            level,
            src,
            cfg.project_id,
            cfg.run_id,
            Some(cfg.agent_id),
            msg,
            details,
        );
    };
    let (mut active_idx, mut ops, mut tool_errors, mut stream_recoveries) =
        (0usize, 0u32, 0u32, 0u8);

    for turn in 0..cfg.max_turns {
        if cfg.cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        let primary = &model_candidates[active_idx];
        let remaining = model_candidates.get(active_idx + 1..).unwrap_or_default();
        let use_low_reasoning = cfg.low_reasoning && active_idx == 0;
        let (req_model, req_models) = if use_low_reasoning {
            (Some(primary.clone()), None)
        } else {
            route_models(primary, remaining)
        };
        if is_specialist {
            prune_captured_images(messages);
        }
        let req = ChatRequest {
            model: req_model,
            models: req_models,
            messages: messages.clone(),
            tools: Some(cfg.tools.clone()),
            session_id: Some(format!("solaris-{}-{}", cfg.project_id, cfg.agent_id)),
            provider: Some(ProviderPreferences {
                allow_fallbacks: Some(true),
                require_parameters: (!use_low_reasoning).then_some(true),
                ..ProviderPreferences::default()
            }),
            reasoning: use_low_reasoning.then(|| ReasoningConfig {
                effort: Some("low".to_string()),
                ..ReasoningConfig::default()
            }),
            max_tokens: Some(max_tokens),
            temperature: Some(temperature),
            ..ChatRequest::default()
        };

        let pulse_label = match policy {
            WorkerPolicy::Specialist { .. } => format!("editing turn {}", turn + 1),
            WorkerPolicy::Scene { scene, .. } => {
                let title: String = scene.title.chars().take(18).collect();
                format!("S{}: {title}", scene.scene_index)
            }
        };
        let resp = match stream_chat_with_cursor_pulse(
            cfg.openrouter,
            &req,
            cfg.cancel,
            cfg.backend,
            cfg.project_id,
            cfg.agent_id,
            cfg.role,
            &[cfg.base_anchor.as_str()],
            &pulse_label,
            450,
        )
        .await
        {
            Ok(r) => r,
            Err(err) => {
                if is_recoverable_truncation_error(&err)
                    && stream_recoveries < 2
                    && turn + 1 < cfg.max_turns
                {
                    stream_recoveries += 1;
                    tool_errors += 1;
                    let prev = primary.clone();
                    if active_idx + 1 < model_candidates.len() {
                        active_idx += 1;
                        strip_reasoning_details(messages);
                    }
                    let next = &model_candidates[active_idx];
                    let (warn_msg, coaching) =
                        policy.truncation_recovery(cfg.agent_id, cfg.role, turn, &prev, next);
                    log(
                        LogLevel::Warn,
                        "openrouter",
                        warn_msg,
                        Some(err.to_string()),
                    );
                    push_coaching_user_message(messages, coaching);
                    continue;
                }
                let fatal_msg = if is_specialist {
                    format!(
                        "Specialist '{}' OpenRouter error on turn {}: {err}",
                        cfg.agent_id,
                        turn + 1
                    )
                } else {
                    format!("Scene worker '{}' OpenRouter error: {err}", cfg.agent_id)
                };
                log(
                    LogLevel::Error,
                    "openrouter",
                    fatal_msg,
                    Some(format!("model={primary}")),
                );
                return Err(err);
            }
        };

        let served = resp.model.as_deref().unwrap_or(primary).to_string();
        let finish_reason = resp.finish_reason().unwrap_or("unknown").to_string();
        let usage = resp.usage_summary();
        let Some(choice) = resp.choices.into_iter().next() else {
            break;
        };
        let assistant_msg = choice.message;
        let tool_calls = assistant_msg.tool_calls.clone().unwrap_or_default();
        let turn_details = is_specialist
            .then(|| {
                assistant_msg
                    .content
                    .as_ref()
                    .map(|c| c.as_text())
                    .filter(|s| !s.trim().is_empty())
            })
            .flatten();
        let turn_level = if finish_reason == "length" {
            LogLevel::Warn
        } else {
            LogLevel::Debug
        };
        let turn_msg = format!(
            "{} turn {} ({served}, finish={finish_reason}, {usage}, {} tool call(s))",
            cfg.agent_id,
            turn + 1,
            tool_calls.len()
        );
        log(turn_level, "openrouter", turn_msg, turn_details);

        messages.push(assistant_msg);
        if tool_calls.is_empty() {
            if let Some(nudge) = policy.on_empty_tool_calls(cfg, turn).await {
                messages.push(ChatMessage::user_text(nudge));
                continue;
            }
            break;
        }

        execute_worker_tool_calls(
            cfg,
            tool_calls,
            messages,
            policy,
            &mut ops,
            &mut tool_errors,
            DEFAULT_READ_ONLY_TOOL_CONCURRENCY,
        )
        .await?;

        if matches!(
            policy,
            WorkerPolicy::Scene { placed_scene: true, preflight_needs_fix, preflight_fixes_attempted, .. }
                if !*preflight_needs_fix || *preflight_fixes_attempted >= 1
        ) {
            break;
        }
    }

    match policy {
        WorkerPolicy::Specialist { .. } if ops == 0 && tool_errors > 0 => {
            Err(AgentError::ToolError(format!(
                "specialist '{}' committed 0 mutating ops ({tool_errors} tool error(s))",
                cfg.agent_id
            )))
        }
        WorkerPolicy::Scene {
            scene,
            placed_scene: false,
            ..
        } => Err(AgentError::ToolError(format!(
            "scene worker '{}' did not place scene {} ({tool_errors} tool error(s))",
            cfg.agent_id, scene.scene_index
        ))),
        _ => Ok(ops),
    }
}

const fn role_uses_attached_documents(role: AgentRole) -> bool {
    matches!(
        role,
        AgentRole::Razor | AgentRole::BRoll | AgentRole::Caps | AgentRole::Gfx
    )
}

const fn role_uses_saved_gfx_assets(role: AgentRole) -> bool {
    matches!(role, AgentRole::Gfx)
}

const fn worker_on_demand_context_note(role: AgentRole) -> &'static str {
    if matches!(role, AgentRole::Gfx) {
        " Context JSON is role-scoped; call `media_get_manifest` or `assets_search` to inspect any omitted media intelligence or graphics template `props_schema`/`default_props` on demand."
    } else {
        " Context JSON is role-scoped; call `media_get_manifest` to inspect any omitted media intelligence fields on demand."
    }
}

#[allow(clippy::too_many_arguments)]
fn build_worker_user_prompt(
    role: AgentRole,
    instruction: &str,
    programmatic_visuals: bool,
    target_duration_sec: f64,
    project: &Project,
    brand: &BrandPlaybook,
    assets: &[SavedCodeAsset],
    director_plan: Option<&DirectorPlan>,
    attached_documents: Option<&[serde_json::Value]>,
) -> serde_json::Value {
    let compact_media = crate::media_summary::summarize_media_pool(
        &project.media_pool,
        crate::media_summary::MediaSummaryPreset::for_worker_role(role),
    );

    let compact_tracks: Vec<serde_json::Value> = project
        .tracks
        .iter()
        .filter(|t| !t.clips.is_empty())
        .map(|t| {
            let clips: Vec<serde_json::Value> = t
                .clips
                .iter()
                .map(|c| {
                    json!({
                        "id": c.id,
                        "label": c.label,
                        "start_sec": c.start_sec,
                        "duration_sec": c.duration_sec,
                    })
                })
                .collect();
            json!({ "id": t.id, "code": t.code, "clips": clips })
        })
        .collect();

    let burned_in_subtitles = director_plan.is_some_and(|p| p.burned_in_subtitles);
    let burned_in_subtitle_region = director_plan
        .map(|p| p.burned_in_subtitle_region.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("none");
    let subject_safe_regions = director_plan
        .map(|p| p.subject_safe_regions.as_str())
        .unwrap_or("");
    let footage_palette: Vec<String> = director_plan
        .map(|p| p.footage_palette.clone())
        .unwrap_or_default();

    let mut prompt = json!({
        "task": instruction,
        "project_id": project.id,
        "production_mode": if programmatic_visuals { "programmatic_zero_asset" } else { "footage_edit" },
        "target_duration_sec": target_duration_sec,
        "canvas": project.canvas,
        "brand": brand_context_json(brand),
        "burned_in_subtitles": burned_in_subtitles,
        "burned_in_subtitle_region": burned_in_subtitle_region,
        "subject_safe_regions": subject_safe_regions,
        "footage_palette": footage_palette,
        "media_pool": compact_media,
        "placed_tracks": compact_tracks,
    });
    let obj = prompt.as_object_mut().expect("worker prompt json object");

    if role_uses_attached_documents(role) {
        obj.insert(
            "attached_documents".into(),
            json!(attached_documents.unwrap_or(&[])),
        );
    }

    if role_uses_saved_gfx_assets(role) {
        let compact_assets: Vec<serde_json::Value> = assets
            .iter()
            .map(|a| {
                json!({
                    "id": a.id,
                    "name": a.name,
                    "category": a.category,
                    "default_duration_sec": a.default_duration_sec,
                })
            })
            .collect();
        obj.insert("saved_gfx_assets".into(), json!(compact_assets));
    }

    prompt
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_llm_worker_loop(
    backend: &Arc<dyn SolarisBackend>,
    openrouter: &OpenRouterClient,
    model: &str,
    fallbacks: &[String],
    low_reasoning: bool,
    run_id: &str,
    programmatic_visuals: bool,
    target_duration_sec: f64,
    project: &Project,
    brand: &BrandPlaybook,
    assets: &[SavedCodeAsset],
    director_plan: Option<&DirectorPlan>,
    agent_id: &str,
    role: AgentRole,
    allowed_tracks: &[&str],
    instruction: &str,
    max_turns: usize,
    mode: SwarmRunMode,
    prefetched_documents: Option<&[serde_json::Value]>,
    cancel: &CancellationToken,
    ops_counter: &Arc<AtomicU32>,
) -> Result<u32, AgentError> {
    let mut skill_sections: Vec<String> = skills_for_role(role)
        .into_iter()
        .map(|s| format!("## {}\n{}", s.name, s.content))
        .collect();
    for r in skill_references_for_role(role) {
        skill_sections.push(format!(
            "## {}/{}\n{}",
            r.skill_name, r.relative_path, r.content
        ));
    }
    let skills = skill_sections.join("\n\n");

    let attached_documents = if role_uses_attached_documents(role) {
        Some(match prefetched_documents {
            Some(docs) => docs.to_vec(),
            None => collect_document_excerpts(backend.as_ref(), project, cancel).await?,
        })
    } else {
        None
    };

    let programmatic_role_brief = if programmatic_visuals {
        match role {
            AgentRole::Gfx => format!(
                "\n\n## PROGRAMMATIC ZERO-ASSET MOTION GRAPHICS MODE\n\
                 No camera footage or images were imported. You are building the ENTIRE {:.1}s visual video programmatically on track `g1`!\n\
                 - Program 6 to 8 distinct, contiguous full-canvas HTML/CSS/SVG/GSAP scenes via `gfx_place` (`inline_html`), covering `0.0s` through `{:.1}s` with ZERO black gaps (each scene ~3.0–4.5s, contiguous `start_sec`).\n\
                 - **CRITICAL PACING & TOKEN RULE**: Place ONLY **1 or 2 scenes per turn**! NEVER batch 4+ full-canvas HTML tool calls into one response (that overflows output tokens and truncates JSON).\n\
                 - **Call `gfx_place` directly** — it ALREADY runs deterministic HTML linting automatically and returns exact errors if anything needs fixing. Do NOT waste tokens calling `gfx_lint_html` first.\n\
                 - Keep each scene compact (~2–4 KB of crisp HTML/CSS/SVG/GSAP) yet visually rich: fill the full canvas (`position:fixed;inset:0;width:100vw;height:100vh;overflow:hidden;`), extend layered gradient/ambient-glow/grid atmosphere across the FULL `100vh` (so the bottom half never looks like a dead pitch-black void), and build bold editorial typography, bespoke inline `<svg viewBox=...>` diagrams, crisp non-blurred UI cards, and consistent icons.\n\
                 - Use responsive viewport units (`vw`, `vh`, `vmin`, `clamp(...)`, `%`, `<svg viewBox>`) so every scene renders identically in both compact Studio preview and full {}x{} export. In vertical 9:16, stack diagrams vertically (1–2 columns max, NEVER 4 horizontal columns) and keep readable labels `>= 14px`.\n\
                 - `window.gsap` is ALREADY pre-loaded globally offline — NEVER write `<script src=...>` or `<link>` tags; write ONLY inline `<script>...</script>` (`window.__timelines = window.__timelines || {{}}; const tl = gsap.timeline({{paused:true}}); ... window.__timelines['main'] = tl;`) OR CSS `@keyframes`. Complete primary headline entrance by `t <= 0.35s` and keep elements visible (no fade-to-black before exit).\n\
                 - Use brand CSS variables (`--brand-bg`, `--brand-surface`, `--brand-ink`, `--brand-accent`, `--brand-accent-secondary`, `--brand-font-display`, `--brand-font-body`); all 5 font faces (`Sora`, `Instrument Serif` normal & italic, `Inter`, `JetBrains Mono`) are bundled offline. Never print internal Solaris asset IDs (e.g. `progress-bar-solar`) as visible text.\n\
                 - Balanced vertical framing: in 9:16 portrait, if T1 captions exist keep foreground inside `6vh..62vh` (`64vh..76vh` clear for captions); when NO T1 captions exist, compose varied full-stage scenes across `8vh..84vh` (full-bleed hero illustrations/SVGs, bold kinetic typography, clean visual callouts) so the bottom half is never an empty black void without repeating the same boxed slide template on every scene. NEVER add scene counters (`01 / 06`, `2/6`) or bottom loading/progress bars unless the user explicitly requested them. Never render heavily blurred ghost cards (`filter: blur(...)` on text cards), keep icons 100% consistent, prevent any badge/label from overlapping or clipping text, and never repeat list items verbatim in subtitles. Leave `transform` at `(0,0)` for full-canvas scenes.\n\
                 - Follow strict sandbox rules: root `<div class=\"clip\" data-start=\"0\" data-duration=\"...\">`, ZERO `<script src=...>`, ZERO external URLs/CDNs, ZERO `Math.random`, `Date.now`, `setInterval`, `setTimeout`, `requestAnimationFrame`, `fetch`.\n\
                 - After all scenes cover `0.0s..{:.1}s`, reply concisely — Director runs final Vision QA automatically after specialists finish.",
                target_duration_sec,
                target_duration_sec,
                project.canvas.width,
                project.canvas.height,
                target_duration_sec
            ),
            AgentRole::Caps => "\n\n## ZERO-ASSET CAPTIONS MODE\n\
                 No footage or images were imported. Narration with a transcript was detected on the timeline (V1/A1), so call `captions_generate_from_transcript` to caption it. Never invent or script caption text. Reply concisely once done; Director runs full QA automatically after all specialists finish."
                .to_string(),
            _ => String::new(),
        }
    } else {
        match role {
            AgentRole::Caps => "\n\n## FOOTAGE CAPTIONS & BURNED-IN SUBTITLE HYGIENE\n\
                 Check `burned_in_subtitles`, `burned_in_subtitle_region`, `subject_safe_regions`, `footage_palette`, and `brand.lock_brand_palette` in your context JSON:\n\
                 - **IF `burned_in_subtitles` IS `true`**: Raw subtitles are ALREADY baked into the source footage at `burned_in_subtitle_region`! NEVER awkwardly stack duplicate tiny or loud yellow karaoke pills right above raw burned-in subtitles. Choose the cleanest strategy for the prompt: either style/place `T1` captions to cleanly replace/mask that `burned_in_subtitle_region` band (high-contrast boxed/pill caption or `editorial_serif` aligned over the raw band), OR place concise emphasis captions cleanly clear of the raw text (`subject_safe_regions` / upper safe band via `captions_place_script` or `timeline_set_transform`), OR rely on `T2` editorial titles and leave `T1` empty if replacement/emphasis captions were not requested.\n\
                 - **IF `burned_in_subtitles` IS `false`**: Call `captions_generate_from_transcript` for crisp 2-4 word bursts on `T1` positioned inside the social safe zone clear of `subject_safe_regions` (prefer `editorial_serif`—defaulting to bundled `Instrument Serif` + `#E8C57B`—for refined editorial/creator cuts).\n\
                 - **PROPER-NOUN & LYRIC SPELLING VERIFICATION**: Always cross-check Whisper transcript words against proper names (people, pets, songs), artist/brand names, and key phrases mentioned in the user prompt or visible in the footage; when `burned_in_subtitles` is `true`, verify proper-noun spellings directly against the visible burned-in captions in video frames rather than raw STT phonetic guesses, and fix any misspelled clips immediately via `captions_update_clip`.\n\
                 - Harmonize `highlight_color` and styling (`captions_set_style`) with `footage_palette` unless `brand.lock_brand_palette` is `true` (when locked, strictly use `brand.tokens`)."
                .to_string(),
            AgentRole::Gfx => "\n\n## FOOTAGE OVERLAY GFX MODE (G1 OVERLAYS & T2 TITLES)\n\
                 Real camera footage is playing on V1/V2! You own `g1` (transparent GFX overlays, cards, lower-thirds, callouts) and `t2` (kinetic HTML/GSAP titles rendered above `T1` spoken captions and `G1`).\n\
                 - **INSPECT VISUAL CONTEXT FIRST**: Read `subject_safe_regions` (including per-shot `wide` vs `close-up` framing shifts), `burned_in_subtitles` / `burned_in_subtitle_region`, `footage_palette`, `media_pool[*].intelligence.scene_cuts`, and `brand.lock_brand_palette` in your context JSON.\n\
                 - **TRANSPARENT BACKGROUNDS ONLY**: Always set `html, body { background: transparent !important; }` and NEVER paint an opaque full-screen backdrop covering the video unless the user explicitly requested a full-screen title card/intertitle.\n\
                 - **SAFE-ZONE PLACEMENT & CUT-ALIGNED TIMING**: Place overlays in clear headroom (`6vh..22vh`), perimeter framing, or clean lower-third slots strictly clear of faces, eyes, hands, microphones (`subject_safe_regions`), `T1` captions, and any `burned_in_subtitle_region`. Snap floating `G1`/`T2` overlay out-points (`start_sec + duration_sec`) to finish cleanly BEFORE shot cuts (`V1` cuts / `scene_cuts`) so beat cards/pills never linger across a cut onto a close-up face.\n\
                 - **VISIBLE BURNED-IN SPELLING CHECK**: When `burned_in_subtitles` is `true`, verify proper-noun spellings (people, pets, songs) against the visible burned-in captions in video frames rather than raw STT phonetic guesses.\n\
                 - **TRACK DISCIPLINE & TYPOGRAPHY**: Place editorial kinetic typography titles/chapter cards on `T2` (`gfx_place` with `track_id: \"t2\"`) and graphic cards/lower-thirds/badges on `G1` (`gfx_place` with `track_id: \"g1\"`). All 5 font faces (`Sora`, `Instrument Serif` normal/italic, `Inter`, `JetBrains Mono`) are bundled offline.\n\
                 - **COLOR HARMONY & ANTI-DARK-BOX RESTRAINT**: Harmonize colors with `footage_palette` (unless `brand.lock_brand_palette` is `true`, when `--brand-*` tokens apply), alternating visual forms across the cut (e.g. `editorial-headline-split` on `t2`, `magazine-frame-border`, warm-cream `prompt-composer-card`, `editorial-profile-pill` via `assets_search`) instead of stamping dark translucent orange boxes on every beat.\n\
                 - **CONCRETE PROPS REQUIRED**: Whenever placing a saved template via `asset_id` (from `assets_search`), ALWAYS pass concrete, non-empty `props` values matching its `props_schema` — NEVER leave `{{placeholder}}` braces or template tokens in visible HTML! Keep inline HTML compact (~1.5-3 KB) and call `gfx_place` directly."
                .to_string(),
            AgentRole::Grade => "\n\n## FOOTAGE COLOR GRADE MODE\n\
                 Inspect `footage_palette` and `subject_safe_regions` in your context JSON, and call `color_get_scope_stats` and `preview_capture_frame` on active V1 timestamps to inspect the actual footage before grading.\n\
                 - Adjust `exposure`, `brightness`, `contrast`, `saturation`, `temp`, `tint`, and `lift`/`gamma`/`gain` with restraint while preserving natural skin tones. Use `color_place_grade_clip` on `fx` if different scenes need different grades."
                .to_string(),
            AgentRole::Razor => "\n\n## FOOTAGE SPINE EDITING MODE\n\
                 STRICT CUTTING DISCIPLINE: ONLY split, trim, cut silences, shorten, or apply punch-in scale zooms on `V1`/`A1` when the user prompt or `spine_notes` explicitly asks for cuts, trims, silence removal, jump cuts, or tighter pacing. Otherwise, place the full A-roll/voice media intact from `source_in_sec: 0.0` at `scale: 1.0` with ZERO unsolicited cuts or silence removals. When cuts ARE requested, inspect `subject_safe_regions` and `burned_in_subtitles` in your context JSON to avoid punch-in scale crops that slice off faces/eyes or clip raw burned-in subtitles at the frame edge."
                .to_string(),
            _ => String::new(),
        }
    };

    let on_demand_context_note = worker_on_demand_context_note(role);
    let mode_override = if mode == SwarmRunMode::Refine {
        "\n\n## REFINEMENT / EDIT-EXISTING-CUT MODE\nYou are editing an EXISTING timeline cut. Preserve existing clips unless the user asked to change or remove them; edit existing clips by clip id when modifying them, and add newly requested elements cleanly on your tracks without duplicating existing clips."
    } else {
        " Track locking and pre-edit keyframe scouting are handled automatically by the runtime; only call tools present in your provided tool schema."
    };
    let system_prompt = format!(
        "You are Solaris specialist '{agent_id}' ({role:?}) on project '{}'. \
         You may ONLY mutate tracks {:?}. Call only the provided tools to make clean atomic edits, then reply concisely when finished.{on_demand_context_note}{mode_override}{programmatic_role_brief}\n\n{skills}",
        project.id, allowed_tracks
    );
    let user_prompt = build_worker_user_prompt(
        role,
        instruction,
        programmatic_visuals,
        target_duration_sec,
        project,
        brand,
        assets,
        director_plan,
        attached_documents.as_deref(),
    )
    .to_string();

    let mut messages = vec![
        ChatMessage::system_cached(system_prompt),
        ChatMessage::user_text_cached(user_prompt),
    ];
    let tools = worker_tools(role, mode);
    let meta = CommandMeta {
        agent_id: agent_id.to_string(),
        role,
        reason: Some("swarm worker".to_string()),
    };
    let cfg = WorkerLoopConfig {
        backend,
        openrouter,
        model,
        fallbacks,
        low_reasoning,
        run_id,
        project_id: &project.id,
        agent_id,
        role,
        allowed_tracks,
        mode,
        base_anchor: default_anchor_for_role(role, allowed_tracks),
        max_turns,
        tools,
        meta,
        cancel,
        ops_counter,
    };
    let mut policy = WorkerPolicy::Specialist {
        programmatic_visuals,
        target_duration_sec,
        coverage_nudges: 0,
    };
    run_worker_turn_loop(&cfg, &mut messages, &mut policy).await
}

/// Dedicated high-craft micro-agent that authors and places a SINGLE programmatic full-canvas
/// HTML/CSS/SVG/GSAP scene on `g1` in parallel with sibling scene agents.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_programmatic_scene_worker(
    backend: &Arc<dyn SolarisBackend>,
    openrouter: &OpenRouterClient,
    model: &str,
    fallbacks: &[String],
    low_reasoning: bool,
    run_id: &str,
    run_tag: &str,
    project: &Project,
    brand: &BrandPlaybook,
    art_direction: &str,
    prompt: &str,
    scene: &SceneSpec,
    total_scenes: usize,
    agent_id: &str,
    mutation_agent_id: &str,
    cancel: &CancellationToken,
    ops_counter: &Arc<AtomicU32>,
) -> Result<u32, AgentError> {
    let scene_anchor = format!("timeline.track.g1@{:.2}", scene.start_sec);
    let _ = backend
        .emit_cursor_pulse(
            &project.id,
            agent_id,
            AgentRole::Gfx,
            &scene_anchor,
            &format!("designing S{}", scene.scene_index),
        )
        .await;

    let clip_id = format!("gfx-s{:02}-{run_tag}", scene.scene_index);

    let is_portrait = project.canvas.height > project.canvas.width;
    let has_captions = narration_expected(project)
        || project.tracks.iter().any(|t| {
            t.kind == TrackKind::Text
                && !t.muted
                && (!t.clips.is_empty()
                    || t.clips
                        .iter()
                        .any(|c| matches!(c.payload, ClipKind::Caption { .. })))
        });
    let layout_zone_rule = match (is_portrait, has_captions) {
        (true, true) => {
            "VERTICAL 9:16 SAFE-BAND LAYOUT (T1/T2 TEXT ACTIVE — ZERO OVERLAP): Keep ALL foreground content (top pill, headline, cards, diagrams, lower badges) cleanly between `top: 6vh` and `62vh` (`max-height: 56vh` container starting at `6vh`) so `64vh..76vh` stays clear for `T1` kinetic captions (`y=0.20`) / `T2` titles and `78vh..100vh` stays clear for social UI. Extend layered radial glows, architectural grid lines, and bottom horizon glow across the FULL `100vh`. Stack cards/diagrams vertically (1–2 columns max, NEVER 4 horizontal columns) and keep all readable body/SVG label text >= 14px (SVG `font-size >= 18` in a `540`-wide `viewBox`)."
        }
        (true, false) => {
            "VERTICAL 9:16 FULL-STAGE LAYOUT (NO T1/T2 CAPTIONS — ZERO BOTTOM-HALF VOID): This video has NO T1 captions (and no T2 text overlays), so DO NOT cram everything into the top 55%! Use a 3-zone CSS Grid (`display:grid;grid-template-rows:auto 1fr auto;row-gap:2vh;align-items:center;padding:7vh 5vw 13vh;box-sizing:border-box;`) inside `position:fixed;inset:0;width:100vw;height:100vh;` so Header, Hero Visual (`1fr`, occupying ~50–65% of stage height), and Bottom Takeaway/Legend automatically fill `7vh..87vh` (strictly inside the `6vh..88vh` safe zone) with ZERO bottom-half dead void and `>= 18px` vertical clearance between `header`/`.sub` and `.hero`. NEVER force `height:100%` stretch on tall `.hero` cards or apply `scale > 1.0` to a full-height card into the header subtitle or footer. Extend rich layered ambient glows and subtle atmosphere across the FULL `100vh`. Stack elements vertically (1–2 columns max, NEVER 4 horizontal columns) and keep all readable body/SVG label text >= 14px (SVG `font-size >= 18` in a `540`-wide `viewBox`) with generous horizontal padding so no text or badge ever clips."
        }
        (false, true) => {
            "WIDESCREEN/SQUARE SAFE-BAND LAYOUT (T1/T2 TEXT ACTIVE): Keep ALL foreground content cleanly inside `6vh..72vh` so `75vh..88vh` stays completely clear for `T1` kinetic captions / `T2` titles. Keep all readable body/diagram text >= 15px."
        }
        (false, false) => {
            "WIDESCREEN/SQUARE FULL-STAGE LAYOUT (NO T1/T2 CAPTIONS): Use a 3-zone CSS Grid (`display:grid;grid-template-rows:auto 1fr auto;row-gap:2vh;align-items:center;padding:6vh 5vw 8vh;box-sizing:border-box;`) inside `position:fixed;inset:0;width:100vw;height:100vh;` so Header, Hero Visual (`1fr`), and Bottom Callout balance cleanly across `6vh..92vh` with zero dead voids and `>= 18px` clearance from `header`/`.sub` (never force `height:100%` + `scale > 1.0` on tall `.hero` cards). Keep all readable body/diagram text >= 15px."
        }
    };

    // Keep scene micro-agent context lean (omit the 21 KB move-playbook catalog meant for
    // Director planning) so attention & reasoning focus on crisp HTML/SVG geometry.
    let craft_refs: String = [
        "skill://captions-and-gfx/references/gfx-contract.md",
        "skill://captions-and-gfx/references/motion-craft.md",
        "skill://captions-and-gfx/references/visual-worlds.md",
    ]
    .iter()
    .filter_map(|uri| get_skill_resource(uri))
    .map(|r| format!("## {}/{}\n{}", r.skill_name, r.relative_path, r.content))
    .collect::<Vec<_>>()
    .join("\n\n");

    let palette_rule = if brand.lock_brand_palette {
        "BRAND PALETTE LOCKED (STRICT): `brand.lock_brand_palette` is TRUE — you MUST use the Brand Playbook CSS variables (`--brand-bg`, `--brand-surface`, `--brand-ink`, `--brand-accent`, `--brand-accent-secondary`, `--brand-font-display`, `--brand-font-body`) even if the user prompt mentions other hex colors. Only use semantic green (`#2BD67B`) or semantic red (`#FF5A5F`) for explicit success/alert states."
    } else {
        "BRAND VS. PROMPT PALETTE PRECEDENCE: Default to Brand CSS variables (`--brand-bg`, `--brand-surface`, `--brand-ink`, `--brand-accent`, `--brand-accent-secondary`, `--brand-font-display`, `--brand-font-body`). When the user prompt explicitly specifies custom hex colors (e.g., `#0A0F1C`, `#00E5FF`, `#FF4D4D`), honor those exact hex colors directly while still binding typography to `var(--brand-font-display, Sora)` and `var(--brand-font-body, Sora)`."
    };

    // Keep the entire system prompt static across sibling scene workers so
    // prefix-based prompt caching hits across all parallel scenes in the run.
    let system_prompt = format!(
        "You are a Solaris motion-design micro-agent authoring a SINGLE programmatic full-canvas scene on track `g1` for the scene assignment provided in the user JSON.\n\
         ## STUDIO CRAFT & SANDBOX CONTRACT\n\
         - Call `gfx_place` DIRECTLY with `inline_html` on Turn 1 (do NOT call `gfx_lint_html` first; `gfx_place` lints automatically and returns exact errors if anything needs fixing).\n\
         - Always design strictly for the active project `canvas` (`{}x{}`) set in the Studio UI, even if the user prompt text mentions a different aspect ratio.\n\
         - CROSS-SCENE ALIGNMENT CONSISTENCY: Strictly obey the `header_alignment` (`center` or `left`) and eyebrow/subtitle hierarchy specified in `art_direction` (default to `text-align: center` if unspecified) so all parallel scenes share one unified visual spine.\n\
         - Fill the entire canvas (`position:fixed;inset:0;width:100vw;height:100vh;overflow:hidden;`) with a cohesive, broadcast-grade visual composition: extend rich layered ambient radial glows, subtle architectural grid/mesh lines, and subtle bottom horizon glow across the ENTIRE `100vh` (so the bottom 40% never looks like an empty pitch-black void), with bold editorial typography and bespoke inline `<svg viewBox=...>` visuals.\n\
         - {layout_zone_rule} Keep `transform` at default `(0,0)`.\n\
         - SVG & DIAGRAM ANTI-COLLISION & CENTERING (CRITICAL): Render multi-word labels, risk cards, callouts, and pills in HTML CSS Flex/Grid containers — NEVER hand-place `<text x y>` or `position:absolute` labels over dense SVG node graphs (especially in Portuguese/Spanish where phrases run longer). Scope backdrop SVGs with a direct-child selector (`.funnel > svg`) or explicit class, and place 9:16 badges in normal Flex/Grid flow (see `gfx-contract.md` #5). When a short label (`<= 2` words) sits near an SVG node, offset it cleanly outside the circle radius (`>= 16px` clearance, never touching the ring border or connecting strokes). NEVER place a dot/node on top of a text label or central panel title. Center hero SVG diagrams symmetrically at `(W/2, H/2)` inside their container/shield with `>= 32px` inner padding, and keep radial orbit radii compact enough that wide labels keep `>= 24px` margin from viewport edges. NEVER animate `rotation` or `scale` on an SVG `<g>`/`<path>` without explicit `svgOrigin: \"<cx> <cy>\"` matching the `viewBox` center (rotating around SVG `(0,0)` orbits elements off-center into pills and edges!). NEVER render empty hollow node circles with orphan labels — every node circle must contain a crisp linear icon or a solid glowing core dot.\n\
         - BROADCAST HYGIENE & CONTRAST FLOOR: NEVER render scene or step counters/enumeration badges (`01 / 06`, `02/06`, `ETAPA 02`, `PASSO 1`, `STEP 2`, `Scene 1/6`) and NEVER render bottom loading/progress bars or timeline scrub rails unless the user's prompt explicitly asks for them! Preserve accurate native-language spelling and diacritics (e.g., Portuguese `Não`, `xícara`, `médio`, `atenção` — never strip accents to ASCII), keep any numbered headline count strictly matching the rendered items, keep at least `16px` (`3vw`) clearance from card/viewport edges, keep even secondary footers/disclaimers `>= 14px` CSS rendered size at `>= 0.70` ink opacity (readable at `360px` phone width), never render heavily blurred ghost cards (`filter: blur(...)` on text cards), keep iconography 100% consistent, never repeat card/list item text verbatim in the scene subtitle, and never print internal Solaris asset/tool IDs as visible text.\n\
         - Use responsive viewport units (`vw`, `vh`, `vmin`, `clamp(...)`, `%`, `<svg viewBox>`) so the scene scales crisply across Studio preview and {}x{} export.\n\
         - {palette_rule} All 5 font faces (`Sora`, `Instrument Serif` normal & italic, `Inter`, `JetBrains Mono`) are bundled offline (zero `<link>`/`@import`).\n\
         - GSAP 3 (`window.gsap`) IS ALREADY INJECTED GLOBALLY OFFLINE — NEVER write `<script src=...>` or `<link>` tags! Write ONLY an inline `<script>...</script>` (`window.__timelines = window.__timelines || {{}}; const tl = gsap.timeline({{paused:true}}); ... window.__timelines['main'] = tl;`). Complete the primary headline entrance by `t <= 0.35s` (immediately readable hook!), and overlap staggers so **ALL core hero, output, and footer/takeaway elements finish entering by `<= 45%` of `duration_sec` (max `~1.8s`)** — NEVER delay key elements to `2.1s..2.8s` on a `4.0s` clip, so viewers get comfortable reading hold time and settled frames never show `opacity: 0` voids. ALWAYS add continuous subtle deterministic GSAP mid-scene motion through `data-duration` on every scene `> 3.0s` (e.g., centered `svgOrigin` orbital rotation, animated `stroke-dashoffset` data packets along graph edges, pulsing alert rings, or gentle `scale: 1.0 -> 1.03` push on compact diagrams — NEVER leave a scene frozen motionless for 3–6 seconds!) while keeping landed headlines dead still and core elements at full opacity through the end of the clip (do NOT fade the scene out to black before exit).\n\
         - Strict sandbox rules: root `<div class=\"clip\" data-start=\"0\" data-duration=\"<scene.duration_sec>\">`, ZERO `<script src=...>`, ZERO external URLs/CDNs, ZERO `Math.random`, `Date.now`, `new Date`, `setInterval`, `setTimeout`, `requestAnimationFrame`, `fetch`, `XMLHttpRequest`, `WebSocket`, `import()`.\n\
         - Keep `inline_html` crisp and focused (~2.5–6 KB) so it renders fast and cleanly.\n\
         - `gfx_place` / `gfx_update_clip` runs a live Inspector Chromium preflight automatically — if `preflight_passed` is false, fix those exact selectors immediately with `gfx_update_clip`. Once clean, stop and reply concisely — Inspector verifies full QA >= 80/100 automatically.\n\n{craft_refs}",
        project.canvas.width, project.canvas.height, project.canvas.width, project.canvas.height,
    );

    let user_prompt = json!({
        "agent_id": agent_id,
        "user_request": prompt,
        "art_direction": art_direction,
        "scene": {
            "scene_index": scene.scene_index,
            "total_scenes": total_scenes,
            "clip_id": clip_id,
            "title": scene.title,
            "start_sec": scene.start_sec,
            "duration_sec": scene.duration_sec,
            "visual_brief": scene.visual_brief,
            "motion_cue": scene.motion_cue,
            "synchronized_narration": scene.narration,
        },
        "project_id": project.id,
        "canvas": project.canvas,
        "brand": brand_context_json(brand),
    })
    .to_string();

    let mut messages = vec![
        ChatMessage::system_cached(system_prompt),
        ChatMessage::user_text(user_prompt),
    ];
    let tools: Vec<_> = tools_for_role(AgentRole::Gfx)
        .into_iter()
        .filter(|t| ALLOWED_SCENE_TOOLS.contains(&normalize_tool_name(&t.function.name)))
        .collect();
    let meta = CommandMeta {
        agent_id: mutation_agent_id.to_string(),
        role: AgentRole::Gfx,
        reason: Some(format!(
            "scene {} micro-agent ({agent_id})",
            scene.scene_index
        )),
    };

    let cfg = WorkerLoopConfig {
        backend,
        openrouter,
        model,
        fallbacks,
        low_reasoning,
        run_id,
        project_id: &project.id,
        agent_id,
        role: AgentRole::Gfx,
        allowed_tracks: &["g1"],
        mode: SwarmRunMode::Generate,
        base_anchor: scene_anchor,
        max_turns: 5,
        tools,
        meta,
        cancel,
        ops_counter,
    };
    let mut policy = WorkerPolicy::Scene {
        clip_id,
        scene,
        placed_scene: false,
        preflight_needs_fix: false,
        preflight_fixes_attempted: 0,
    };
    run_worker_turn_loop(&cfg, &mut messages, &mut policy).await
}

pub(crate) fn normalize_programmatic_gfx_place_args(
    args: &mut serde_json::Value,
    clip_id: &str,
    scene: &SceneSpec,
) {
    let Some(obj) = args.as_object_mut() else {
        return;
    };
    obj.insert("clip_id".to_string(), json!(clip_id));
    obj.insert("start_sec".to_string(), json!(scene.start_sec));
    obj.insert("duration_sec".to_string(), json!(scene.duration_sec));
    if obj
        .get("label")
        .and_then(|v| v.as_str())
        .is_none_or(|s| s.trim().is_empty())
    {
        obj.insert("label".to_string(), json!(scene.title));
    }
    // Normalize common HTML field aliases (`html_source` / `html`) into `inline_html`
    // so scene workers never fail with missing inline_html.
    let has_inline_html = obj
        .get("inline_html")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty());
    if !has_inline_html {
        let alias_html = ["html_source", "html"].into_iter().find_map(|key| {
            obj.get(key)
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });
        if let Some(html) = alias_html {
            obj.insert("inline_html".to_string(), json!(html));
        }
    }
    // Programmatic scene workers author bespoke inline_html; stripping any hallucinated
    // asset_id (such as echoing clip_id) prevents unnecessary unknown-asset retries.
    if obj
        .get("inline_html")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty())
    {
        obj.remove("asset_id");
    }
}

pub(crate) fn measure_track_coverage(
    project: &Project,
    track_id: &str,
    target_duration_sec: f64,
) -> (usize, f64) {
    let Some(track) = project.tracks.iter().find(|t| t.id == track_id && !t.muted) else {
        return (0, 0.0);
    };
    let count = track.clips.len();
    if count == 0 || !target_duration_sec.is_finite() || target_duration_sec <= 0.0 {
        return (count, 0.0);
    }
    let mut intervals: Vec<(f64, f64)> = track
        .clips
        .iter()
        .filter(|c| c.start_sec.is_finite() && c.duration_sec.is_finite() && c.duration_sec > 0.0)
        .map(|c| {
            (
                c.start_sec.clamp(0.0, target_duration_sec),
                (c.start_sec + c.duration_sec).clamp(0.0, target_duration_sec),
            )
        })
        .filter(|(s, e)| *e > *s)
        .collect();
    intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut total = 0.0;
    let mut cur_s = 0.0;
    let mut cur_e = 0.0;
    for (s, e) in intervals {
        if s > cur_e {
            total += cur_e - cur_s;
            cur_s = s;
            cur_e = e;
        } else {
            cur_e = cur_e.max(e);
        }
    }
    total += cur_e - cur_s;
    (count, total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use solaris_core_ir::AspectPreset;

    #[test]
    fn strip_json_fence_extracts_json_from_prose_and_code_blocks() {
        let prose_fenced =
            "Here is your plan:\n```json\n{\"hook_summary\":\"Fast hook\"}\n```\nReady!";
        assert_eq!(
            strip_json_fence(prose_fenced),
            r#"{"hook_summary":"Fast hook"}"#
        );

        let prose_raw = "Sure thing! {\"hook_summary\":\"Raw JSON\"} Let me know.";
        assert_eq!(
            strip_json_fence(prose_raw),
            r#"{"hook_summary":"Raw JSON"}"#
        );
    }

    #[test]
    fn worker_scope_blocks_cross_track_mutations_and_out_of_role_tools() {
        let generate = SwarmRunMode::Generate;
        assert!(
            validate_worker_tool_scope(
                AgentRole::BRoll,
                "timeline_place_clip",
                &json!({"track_id": "v1"}),
                &["v2"],
                generate
            )
            .is_err()
        );
        assert!(
            validate_worker_tool_scope(
                AgentRole::BRoll,
                "timeline_place_clip",
                &json!({"track_id": "v2"}),
                &["v2"],
                generate
            )
            .is_ok()
        );
        assert!(
            validate_worker_tool_scope(
                AgentRole::Gfx,
                "color_set_grade",
                &json!({"project_id": "p1"}),
                &["g1"],
                generate
            )
            .is_err()
        );
        for forbidden in [
            "project_undo",
            "project_create",
            "render_export",
            "project_run_qa",
        ] {
            assert!(
                validate_worker_tool_scope(
                    AgentRole::Gfx,
                    forbidden,
                    &json!({"project_id": "p1"}),
                    &["g1"],
                    generate
                )
                .is_err(),
                "expected Gfx to be blocked from {forbidden}"
            );
        }
    }

    #[test]
    fn caption_and_gfx_edit_tools_are_rejected_outside_their_roles() {
        let roles = [
            AgentRole::Razor,
            AgentRole::BRoll,
            AgentRole::Grade,
            AgentRole::Mix,
            AgentRole::Gfx,
            AgentRole::Caps,
        ];
        for role in roles {
            let caption_args = json!({"project_id": "p1", "clip_id": "c1"});
            let caption_ok = validate_worker_tool_scope(
                role,
                "captions_update_clip",
                &caption_args,
                &["t1"],
                SwarmRunMode::Generate,
            )
            .is_ok();
            assert_eq!(
                caption_ok,
                role == AgentRole::Caps,
                "captions_update_clip for {role:?}"
            );

            let gfx_ok = validate_worker_tool_scope(
                role,
                "gfx_update_clip",
                &caption_args,
                &["g1"],
                SwarmRunMode::Generate,
            )
            .is_ok();
            assert_eq!(
                gfx_ok,
                role == AgentRole::Gfx,
                "gfx_update_clip for {role:?}"
            );
        }
    }

    #[test]
    fn gfx_worker_cannot_call_captions_update_clip_in_any_mode() {
        let args = json!({"project_id": "p1", "clip_id": "c1"});
        for mode in [SwarmRunMode::Generate, SwarmRunMode::Refine] {
            assert!(
                validate_worker_tool_scope(
                    AgentRole::Gfx,
                    "captions_update_clip",
                    &args,
                    &["g1", "t1"],
                    mode
                )
                .is_err(),
                "{mode:?}"
            );
        }
    }

    #[test]
    fn refinement_scope_edits_by_id_and_blocks_placement() {
        let refine = SwarmRunMode::Refine;
        let args = json!({"project_id": "p1", "track_id": "g1", "clip_id": "c1"});
        assert!(
            validate_worker_tool_scope(AgentRole::Gfx, "gfx_update_clip", &args, &["g1"], refine)
                .is_ok()
        );
        assert!(
            validate_worker_tool_scope(
                AgentRole::Gfx,
                "timeline_trim_clip",
                &args,
                &["g1"],
                refine
            )
            .is_ok()
        );
        assert!(
            validate_worker_tool_scope(
                AgentRole::Gfx,
                "gfx_place",
                &json!({"project_id": "p1", "clip_id": "n1"}),
                &["g1"],
                refine
            )
            .is_ok()
        );
        assert!(
            validate_worker_tool_scope(
                AgentRole::Gfx,
                "assets_save",
                &json!({"project_id": "p1", "id": "a1"}),
                &["g1"],
                refine
            )
            .is_err()
        );
        assert!(
            validate_worker_tool_scope(
                AgentRole::Caps,
                "captions_generate_from_transcript",
                &json!({"project_id": "p1"}),
                &["t1"],
                refine
            )
            .is_ok()
        );
        assert!(
            validate_worker_tool_scope(
                AgentRole::Gfx,
                "gfx_place",
                &json!({"project_id": "p1", "clip_id": "n1"}),
                &["g1"],
                SwarmRunMode::Generate
            )
            .is_ok()
        );
        let fx_args = json!({
            "project_id": "p1",
            "clip_id": "fx1",
            "start_sec": 0.0,
            "duration_sec": 4.0
        });
        for mode in [SwarmRunMode::Generate, SwarmRunMode::Refine] {
            assert!(
                validate_worker_tool_scope(
                    AgentRole::Grade,
                    "color_place_grade_clip",
                    &fx_args,
                    &["fx"],
                    mode
                )
                .is_ok(),
                "{mode:?}"
            );
            assert!(
                validate_worker_tool_scope(
                    AgentRole::Grade,
                    "color_place_grade_clip",
                    &fx_args,
                    &["v1"],
                    mode
                )
                .is_err(),
                "{mode:?}"
            );
            assert!(
                validate_worker_tool_scope(
                    AgentRole::Gfx,
                    "color_place_grade_clip",
                    &fx_args,
                    &["fx", "g1"],
                    mode
                )
                .is_err(),
                "{mode:?}"
            );
        }
    }

    #[test]
    fn message_hygiene_strips_reasoning_and_prevents_consecutive_user_turns() {
        let mut msgs = vec![
            ChatMessage::system("sys"),
            ChatMessage::user_text("u1"),
            ChatMessage {
                role: "assistant".to_string(),
                content: Some(MessageContent::Text("a1".to_string())),
                tool_calls: None,
                tool_call_id: None,
                reasoning_details: Some(json!([{"type": "reasoning.text", "text": "thought"}])),
            },
            ChatMessage::user_text("u2"),
        ];
        strip_reasoning_details(&mut msgs);
        assert!(msgs[2].reasoning_details.is_none());

        push_coaching_user_message(&mut msgs, "retry smaller");
        assert_eq!(msgs.len(), 6);
        assert_eq!(msgs[3].role, "user");
        assert_eq!(msgs[4].role, "assistant");
        assert_eq!(msgs[5].role, "user");
    }

    #[test]
    fn measure_track_coverage_handles_nan_without_panic() {
        let proj = Project::new_default("nan_cov", AspectPreset::Vertical9x16);
        let (count, covered) = measure_track_coverage(&proj, "g1", f64::NAN);
        assert_eq!(count, 0);
        assert_eq!(covered, 0.0);
    }

    #[test]
    fn t2_scope_allows_gfx_titles_and_blocks_cross_role_access() {
        for mode in [SwarmRunMode::Generate, SwarmRunMode::Refine] {
            // Gfx with ["g1", "t2"] can place and update kinetic titles on T2
            assert!(
                validate_worker_tool_scope(
                    AgentRole::Gfx,
                    "gfx_place",
                    &json!({"project_id": "p1", "track_id": "t2", "clip_id": "title-1"}),
                    &["g1", "t2"],
                    mode,
                )
                .is_ok(),
                "{mode:?}"
            );
            assert!(
                validate_worker_tool_scope(
                    AgentRole::Gfx,
                    "gfx_update_clip",
                    &json!({"project_id": "p1", "track_id": "t2", "clip_id": "title-1"}),
                    &["g1", "t2"],
                    mode,
                )
                .is_ok(),
                "{mode:?}"
            );
            // Gfx without track_id still succeeds when holding g1/t2, and fails when holding only v2
            assert!(
                validate_worker_tool_scope(
                    AgentRole::Gfx,
                    "gfx_update_clip",
                    &json!({"project_id": "p1", "clip_id": "title-1"}),
                    &["t2"],
                    mode,
                )
                .is_ok(),
                "{mode:?}"
            );
            assert!(
                validate_worker_tool_scope(
                    AgentRole::Gfx,
                    "gfx_update_clip",
                    &json!({"project_id": "p1", "clip_id": "title-1"}),
                    &["v2"],
                    mode,
                )
                .is_err(),
                "{mode:?}"
            );
            // Gfx cannot target T1 (Caps' spoken caption track) or V1
            assert!(
                validate_worker_tool_scope(
                    AgentRole::Gfx,
                    "gfx_place",
                    &json!({"project_id": "p1", "track_id": "t1", "clip_id": "bad"}),
                    &["g1", "t2"],
                    mode,
                )
                .is_err(),
                "{mode:?}"
            );
            // Gfx cannot call caption tools even when holding t2
            assert!(
                validate_worker_tool_scope(
                    AgentRole::Gfx,
                    "captions_update_clip",
                    &json!({"project_id": "p1", "track_id": "t2", "clip_id": "c1"}),
                    &["g1", "t2"],
                    mode,
                )
                .is_err(),
                "{mode:?}"
            );
            // Caps with ["t1"] cannot target t2
            assert!(
                validate_worker_tool_scope(
                    AgentRole::Caps,
                    "captions_generate_from_transcript",
                    &json!({"project_id": "p1", "track_id": "t2"}),
                    &["t1"],
                    mode,
                )
                .is_err(),
                "{mode:?}"
            );
        }

        // Dynamic anchor routing reflects track_id for T2/G1
        assert_eq!(
            anchor_for_tool_call(
                AgentRole::Gfx,
                "gfx_place",
                &json!({"track_id": "t2", "start_sec": 1.5}),
                "timeline.track.g1"
            ),
            "timeline.track.t2@1.50"
        );
        assert_eq!(
            anchor_for_tool_call(
                AgentRole::Caps,
                "captions_place_script",
                &json!({"track_id": "t2", "segments": [{"start_sec": 2.25}]}),
                "timeline.track.t1"
            ),
            "timeline.track.t2@2.25"
        );
    }

    #[test]
    fn normalize_programmatic_gfx_place_args_strips_hallucinated_asset_id_when_inline_html_present()
    {
        let scene = SceneSpec {
            scene_index: 3,
            title: "FOMO Orbit".into(),
            start_sec: 10.0,
            duration_sec: 5.0,
            ..SceneSpec::default()
        };
        let mut args = json!({
            "project_id": "p1",
            "clip_id": "wrong-id",
            "asset_id": "gfx-s03-3eb5d8",
            "label": "",
            "start_sec": 0.0,
            "duration_sec": 1.0,
            "inline_html": "<div class=\"clip\">Scene 3</div>"
        });
        normalize_programmatic_gfx_place_args(&mut args, "gfx-s03-3eb5d8", &scene);
        assert_eq!(args["clip_id"], "gfx-s03-3eb5d8");
        assert_eq!(args["start_sec"], 10.0);
        assert_eq!(args["duration_sec"], 5.0);
        assert_eq!(args["label"], "FOMO Orbit");
        assert!(
            args.get("asset_id").is_none(),
            "hallucinated asset_id must be stripped when inline_html is present"
        );
    }

    #[test]
    fn dedupe_model_candidates_preserves_order_and_removes_duplicates() {
        let fallbacks = ["model/primary", "model/a", "model/b", "model/a"].map(str::to_string);
        assert_eq!(
            dedupe_model_candidates("model/primary", &fallbacks),
            vec!["model/primary", "model/a", "model/b"]
        );
        assert_eq!(
            dedupe_model_candidates("model/solo", &[]),
            vec!["model/solo"]
        );
    }

    #[test]
    fn is_recoverable_truncation_error_matches_expected_stream_errors() {
        for msg in [
            "Tool call JSON was TRUNCATED mid-payload",
            "Invalid JSON arguments in stream",
            "stream chunk missing function name",
        ] {
            assert!(is_recoverable_truncation_error(&AgentError::StreamError(
                msg.to_string()
            )));
        }
        assert!(!is_recoverable_truncation_error(&AgentError::StreamError(
            "reset".to_string()
        )));
        assert!(!is_recoverable_truncation_error(&AgentError::Cancelled));
        assert!(!is_recoverable_truncation_error(&AgentError::ToolError(
            "truncated".to_string()
        )));
    }

    #[test]
    fn select_pulse_anchor_cycles_through_anchors_and_handles_empty() {
        let anchors = [
            "timeline.track.g1",
            "timeline.track.t2",
            "timeline.track.t1",
            "effects.library",
        ];
        let got: Vec<_> = (0..6)
            .map(|step| select_pulse_anchor(&anchors, step))
            .collect();
        assert_eq!(
            got,
            vec![
                Some("timeline.track.g1"),
                Some("timeline.track.t2"),
                Some("timeline.track.t1"),
                Some("effects.library"),
                Some("timeline.track.g1"),
                Some("timeline.track.t2"),
            ]
        );
        assert_eq!(
            select_pulse_anchor(&["timeline.track.g1@0.00"], 5),
            Some("timeline.track.g1@0.00")
        );
        assert_eq!(select_pulse_anchor(&([] as [&str; 0]), 0), None);
    }

    fn count_image_urls(msg: &ChatMessage) -> usize {
        match &msg.content {
            Some(MessageContent::Parts(parts)) => parts
                .iter()
                .filter(|p| matches!(p, ContentPart::ImageUrl { .. }))
                .count(),
            _ => 0,
        }
    }

    fn count_evicted_placeholders(msg: &ChatMessage) -> usize {
        match &msg.content {
            Some(MessageContent::Parts(parts)) => parts
                .iter()
                .filter(|p| {
                    matches!(p, ContentPart::Text { text, .. } if text == EVICTED_IMAGE_PLACEHOLDER)
                })
                .count(),
            _ => 0,
        }
    }

    fn push_simulated_visual_turn(
        messages: &mut Vec<ChatMessage>,
        turn: usize,
        images: Vec<String>,
    ) {
        let call_id = format!("call_{turn}");
        messages.push(ChatMessage {
            role: "assistant".to_string(),
            content: None,
            tool_calls: Some(vec![crate::openrouter::ToolCall {
                id: call_id.clone(),
                kind: "function".to_string(),
                function: crate::openrouter::ToolCallFunction {
                    name: "preview_capture_frame".to_string(),
                    arguments: json!({"time_sec": turn as f64}).to_string(),
                },
            }]),
            tool_call_id: None,
            reasoning_details: Some(json!([{"type": "reasoning.text", "text": "inspecting"}])),
        });
        messages.push(ChatMessage::tool_result(
            call_id,
            json!({"ok": true, "summary": format!("captured frame for turn {turn}")}).to_string(),
        ));
        messages.push(captured_images_user_message(images));
    }

    #[test]
    fn prune_captured_images_retains_latest_two_turns_and_replaces_older_with_placeholders() {
        let mut messages = vec![
            ChatMessage::system_cached("system prompt"),
            ChatMessage::user_text_cached("initial user prompt"),
        ];
        for turn in 1..=12 {
            push_simulated_visual_turn(
                &mut messages,
                turn,
                vec![format!("png_t{turn}_a"), format!("png_t{turn}_b")],
            );
        }

        prune_captured_images(&mut messages);

        // Each turn adds 3 messages (assistant, tool, user) after messages[0..2].
        for turn in 1..=12 {
            let user_capture_idx = 2 + (turn - 1) * 3 + 2;
            let msg = &messages[user_capture_idx];
            if turn >= 11 {
                assert_eq!(
                    count_image_urls(msg),
                    2,
                    "turn {turn} should retain both captured images"
                );
                assert_eq!(
                    count_evicted_placeholders(msg),
                    0,
                    "turn {turn} should not have evicted placeholders"
                );
            } else {
                assert_eq!(
                    count_image_urls(msg),
                    0,
                    "turn {turn} should have older images evicted"
                );
                assert_eq!(
                    count_evicted_placeholders(msg),
                    2,
                    "turn {turn} should replace both evicted images with text placeholders"
                );
            }
        }
    }

    #[test]
    fn prune_captured_images_enforces_total_image_cap_across_retained_turns() {
        let mut messages = vec![
            ChatMessage::system_cached("system prompt"),
            ChatMessage::user_text_cached("initial user prompt"),
        ];
        // Turn 1: 2 images, Turn 2: 4 images, Turn 3: 4 images -> cap is 6 total (4 in T3, 2 in T2, 0 in T1).
        push_simulated_visual_turn(&mut messages, 1, vec!["a".into(), "b".into()]);
        push_simulated_visual_turn(
            &mut messages,
            2,
            vec!["c".into(), "d".into(), "e".into(), "f".into()],
        );
        push_simulated_visual_turn(
            &mut messages,
            3,
            vec!["g".into(), "h".into(), "i".into(), "j".into()],
        );

        prune_captured_images(&mut messages);

        let t1 = &messages[2 + 2];
        let t2 = &messages[2 + 3 + 2];
        let t3 = &messages[2 + 6 + 2];
        assert_eq!(count_image_urls(t1), 0);
        assert_eq!(count_evicted_placeholders(t1), 2);
        assert_eq!(count_image_urls(t2), 2);
        assert_eq!(count_evicted_placeholders(t2), 2);
        assert_eq!(count_image_urls(t3), 4);
        assert_eq!(count_evicted_placeholders(t3), 0);

        let total_retained: usize = messages.iter().map(count_image_urls).sum();
        assert_eq!(total_retained, MAX_RETAINED_IMAGES_TOTAL);

        // Turn 4 with 6 images exhausts the total cap on its own, evicting all earlier turns.
        push_simulated_visual_turn(&mut messages, 4, (0..6).map(|i| format!("k{i}")).collect());
        prune_captured_images(&mut messages);
        let t4 = &messages[2 + 9 + 2];
        assert_eq!(count_image_urls(t4), 6);
        assert_eq!(count_image_urls(&messages[2 + 6 + 2]), 0);
        assert_eq!(count_evicted_placeholders(&messages[2 + 6 + 2]), 4);
    }

    #[test]
    fn prune_captured_images_bounds_serialized_chat_request_bytes_and_reduces_total_by_at_least_65_percent()
     {
        let png_100kb = "A".repeat(100 * 1024);
        let mut unpruned_messages = vec![
            ChatMessage::system_cached("system prompt"),
            ChatMessage::user_text_cached("initial user prompt"),
        ];
        let mut pruned_messages = unpruned_messages.clone();

        let mut unpruned_cumulative_bytes = 0usize;
        let mut pruned_cumulative_bytes = 0usize;
        let mut pruned_per_turn_bytes = Vec::with_capacity(12);

        for turn in 1..=12 {
            push_simulated_visual_turn(&mut unpruned_messages, turn, vec![png_100kb.clone()]);
            push_simulated_visual_turn(&mut pruned_messages, turn, vec![png_100kb.clone()]);
            prune_captured_images(&mut pruned_messages);

            let unpruned_req = ChatRequest {
                model: Some("test/model".to_string()),
                messages: unpruned_messages.clone(),
                ..ChatRequest::default()
            };
            let pruned_req = ChatRequest {
                model: Some("test/model".to_string()),
                messages: pruned_messages.clone(),
                ..ChatRequest::default()
            };

            let unpruned_bytes = serde_json::to_vec(&unpruned_req).unwrap().len();
            let pruned_bytes = serde_json::to_vec(&pruned_req).unwrap().len();
            unpruned_cumulative_bytes += unpruned_bytes;
            pruned_cumulative_bytes += pruned_bytes;
            pruned_per_turn_bytes.push(pruned_bytes);
        }

        // Per-turn serialized size must remain bounded at <= 2 retained 100 KB PNGs plus small text overhead.
        let max_pruned_turn_bytes = *pruned_per_turn_bytes.iter().max().unwrap();
        assert!(
            max_pruned_turn_bytes < 250 * 1024,
            "expected per-turn pruned request to stay bounded (< 250 KB), got {max_pruned_turn_bytes} bytes"
        );

        let reduction_pct =
            (1.0 - (pruned_cumulative_bytes as f64 / unpruned_cumulative_bytes as f64)) * 100.0;
        eprintln!(
            "12-turn 100KB visual run cumulative ChatRequest bytes: before={unpruned_cumulative_bytes}, after={pruned_cumulative_bytes}, reduction={reduction_pct:.1}%"
        );
        assert!(
            reduction_pct >= 65.0,
            "expected >= 65% reduction in cumulative bytes sent, got {reduction_pct:.1}%"
        );
    }

    #[test]
    fn prune_captured_images_preserves_prompt_cache_metadata_and_valid_role_order() {
        let mut messages = vec![
            ChatMessage::system_cached("cached system prompt"),
            ChatMessage::user_text_cached("cached initial user prompt"),
        ];
        for turn in 1..=5 {
            push_simulated_visual_turn(
                &mut messages,
                turn,
                vec![format!("img_{turn}_1"), format!("img_{turn}_2")],
            );
            prune_captured_images(&mut messages);
        }

        // Simulate fallback truncation recovery after pruning.
        strip_reasoning_details(&mut messages);
        push_coaching_user_message(&mut messages, "continue with a smaller payload");
        prune_captured_images(&mut messages);

        // Verify messages[0..2] still carry CacheControl::ephemeral().
        for (idx, msg) in messages.iter().enumerate().take(2) {
            match &msg.content {
                Some(MessageContent::Parts(parts)) => {
                    assert_eq!(parts.len(), 1);
                    match &parts[0] {
                        ContentPart::Text { cache_control, .. } => {
                            assert_eq!(
                                cache_control.as_ref(),
                                Some(&crate::openrouter::CacheControl::ephemeral()),
                                "messages[{idx}] must preserve CacheControl::ephemeral()"
                            );
                        }
                        other => panic!("unexpected part in messages[{idx}]: {other:?}"),
                    }
                }
                other => panic!("unexpected content in messages[{idx}]: {other:?}"),
            }
        }

        // Verify strict role ordering and no consecutive user messages.
        assert_eq!(messages[0].role, "system");
        assert_eq!(messages[1].role, "user");
        for pair in messages.windows(2) {
            assert!(
                !(pair[0].role == "user" && pair[1].role == "user"),
                "found consecutive user messages after pruning/recovery"
            );
        }
        // Verify tool_call_id and tool results remain intact on all tool messages.
        for turn in 1..=5 {
            let tool_msg = &messages[2 + (turn - 1) * 3 + 1];
            assert_eq!(tool_msg.role, "tool");
            assert_eq!(
                tool_msg.tool_call_id.as_deref(),
                Some(format!("call_{turn}").as_str())
            );
        }
    }

    struct ParallelToolMockBackend {
        default_read_delay: std::time::Duration,
        per_ms_read_delay: std::collections::HashMap<u64, std::time::Duration>,
        fail_read_ms: std::collections::HashSet<u64>,
        mutate_delay: std::time::Duration,
        active_reads: std::sync::atomic::AtomicUsize,
        max_concurrent_reads: std::sync::atomic::AtomicUsize,
        mutation_active: std::sync::atomic::AtomicBool,
        overlap_with_mutation: std::sync::atomic::AtomicBool,
        events: std::sync::Mutex<Vec<String>>,
        logs: std::sync::Mutex<Vec<LogEntry>>,
    }

    impl ParallelToolMockBackend {
        fn new(default_read_delay: std::time::Duration) -> Self {
            Self {
                default_read_delay,
                per_ms_read_delay: std::collections::HashMap::new(),
                fail_read_ms: std::collections::HashSet::new(),
                mutate_delay: std::time::Duration::from_millis(20),
                active_reads: std::sync::atomic::AtomicUsize::new(0),
                max_concurrent_reads: std::sync::atomic::AtomicUsize::new(0),
                mutation_active: std::sync::atomic::AtomicBool::new(false),
                overlap_with_mutation: std::sync::atomic::AtomicBool::new(false),
                events: std::sync::Mutex::new(Vec::new()),
                logs: std::sync::Mutex::new(Vec::new()),
            }
        }
    }

    impl crate::test_support::TestBackendDelegate for ParallelToolMockBackend {
        fn get_project(
            &self,
            _project_id: &str,
        ) -> crate::backend::BoxFuture<'_, Result<Project, AgentError>> {
            Box::pin(async {
                Ok(Project::new_default(
                    "parallel-test",
                    solaris_core_ir::AspectPreset::Landscape16x9,
                ))
            })
        }

        fn apply_op(
            &self,
            _project_id: &str,
            _command: solaris_core_ir::TimelineCommand,
            _meta: CommandMeta,
        ) -> crate::backend::BoxFuture<'_, Result<(solaris_core_ir::OpResult, Project), AgentError>>
        {
            Box::pin(async move {
                if self.active_reads.load(Ordering::SeqCst) > 0 {
                    self.overlap_with_mutation.store(true, Ordering::SeqCst);
                }
                self.mutation_active.store(true, Ordering::SeqCst);
                self.events.lock().unwrap().push("mutate_start".to_string());
                tokio::time::sleep(self.mutate_delay).await;
                if self.active_reads.load(Ordering::SeqCst) > 0 {
                    self.overlap_with_mutation.store(true, Ordering::SeqCst);
                }
                self.events.lock().unwrap().push("mutate_end".to_string());
                self.mutation_active.store(false, Ordering::SeqCst);
                Ok((
                    solaris_core_ir::OpResult {
                        revision: 1,
                        summary: "Updated color grade".to_string(),
                        ui_anchor: "color.inspector".to_string(),
                    },
                    Project::new_default(
                        "parallel-test",
                        solaris_core_ir::AspectPreset::Landscape16x9,
                    ),
                ))
            })
        }

        fn capture_preview_frame(
            &self,
            _project_id: &str,
            time_sec: f64,
        ) -> crate::backend::BoxFuture<'_, Result<crate::backend::CapturedFrame, AgentError>>
        {
            let ms = (time_sec * 1000.0).round() as u64;
            let delay = self
                .per_ms_read_delay
                .get(&ms)
                .copied()
                .unwrap_or(self.default_read_delay);
            let should_fail = self.fail_read_ms.contains(&ms);
            Box::pin(async move {
                if self.mutation_active.load(Ordering::SeqCst) {
                    self.overlap_with_mutation.store(true, Ordering::SeqCst);
                }
                let in_flight = self.active_reads.fetch_add(1, Ordering::SeqCst) + 1;
                self.max_concurrent_reads
                    .fetch_max(in_flight, Ordering::SeqCst);
                self.events.lock().unwrap().push(format!("read_start:{ms}"));

                tokio::time::sleep(delay).await;

                if self.mutation_active.load(Ordering::SeqCst) {
                    self.overlap_with_mutation.store(true, Ordering::SeqCst);
                }
                self.events.lock().unwrap().push(format!("read_end:{ms}"));
                self.active_reads.fetch_sub(1, Ordering::SeqCst);

                if should_fail {
                    return Err(AgentError::Backend(format!(
                        "frame failed at {time_sec:.2}s"
                    )));
                }
                Ok(crate::backend::CapturedFrame {
                    time_sec,
                    width: 1280,
                    height: 720,
                    png_base64: format!("frame_{ms}"),
                    note: format!("t={time_sec:.2}s"),
                })
            })
        }

        fn emit_log(&self, entry: LogEntry) {
            self.logs.lock().unwrap().push(entry);
        }
    }

    fn make_tool_call(id: &str, name: &str, args: serde_json::Value) -> ToolCall {
        ToolCall {
            id: id.to_string(),
            kind: "function".to_string(),
            function: crate::openrouter::ToolCallFunction {
                name: name.to_string(),
                arguments: args.to_string(),
            },
        }
    }

    fn make_raw_tool_call(id: &str, name: &str, raw_args: &str) -> ToolCall {
        ToolCall {
            id: id.to_string(),
            kind: "function".to_string(),
            function: crate::openrouter::ToolCallFunction {
                name: name.to_string(),
                arguments: raw_args.to_string(),
            },
        }
    }

    fn extract_image_urls(msg: &ChatMessage) -> Vec<String> {
        match &msg.content {
            Some(MessageContent::Parts(parts)) => parts
                .iter()
                .filter_map(|p| match p {
                    ContentPart::ImageUrl { image_url } => Some(image_url.url.clone()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    fn make_test_worker_cfg<'a>(
        backend: &'a Arc<dyn SolarisBackend>,
        openrouter: &'a OpenRouterClient,
        cancel: &'a CancellationToken,
        ops_counter: &'a Arc<AtomicU32>,
        role: AgentRole,
        allowed_tracks: &'a [&'a str],
    ) -> WorkerLoopConfig<'a> {
        WorkerLoopConfig {
            backend,
            openrouter,
            model: "test/model",
            fallbacks: &[],
            low_reasoning: false,
            run_id: "run-1",
            project_id: "p1",
            agent_id: "grade-01",
            role,
            allowed_tracks,
            mode: SwarmRunMode::Generate,
            base_anchor: "color.inspector".to_string(),
            max_turns: 4,
            tools: Vec::new(),
            meta: CommandMeta {
                agent_id: "grade-01".to_string(),
                role,
                reason: Some("test".to_string()),
            },
            cancel,
            ops_counter,
        }
    }

    #[tokio::test]
    async fn parallel_read_only_batch_runs_four_calls_concurrently_under_sequential_sum() {
        let mock = Arc::new(crate::test_support::TestBackendAdapter::new(
            ParallelToolMockBackend::new(std::time::Duration::from_millis(80)),
        ));
        let backend: Arc<dyn SolarisBackend> = mock.clone();
        let openrouter = OpenRouterClient::new(crate::openrouter::OpenRouterConfig::default());
        let cancel = CancellationToken::new();
        let ops_counter = Arc::new(AtomicU32::new(0));
        let cfg = make_test_worker_cfg(
            &backend,
            &openrouter,
            &cancel,
            &ops_counter,
            AgentRole::Grade,
            &["fx"],
        );
        let mut policy = WorkerPolicy::Specialist {
            programmatic_visuals: false,
            target_duration_sec: 10.0,
            coverage_nudges: 0,
        };
        let mut messages = vec![
            ChatMessage::system_cached("sys"),
            ChatMessage::user_text_cached("usr"),
        ];
        let mut ops = 0u32;
        let mut tool_errors = 0u32;
        let tool_calls = vec![
            make_tool_call(
                "c1",
                "preview_capture_frame",
                json!({"project_id": "p1", "time_sec": 1.0}),
            ),
            make_tool_call(
                "c2",
                "preview_capture_frame",
                json!({"project_id": "p1", "time_sec": 2.0}),
            ),
            make_tool_call(
                "c3",
                "preview_capture_frame",
                json!({"project_id": "p1", "time_sec": 3.0}),
            ),
            make_tool_call(
                "c4",
                "preview_capture_frame",
                json!({"project_id": "p1", "time_sec": 4.0}),
            ),
        ];

        let started = std::time::Instant::now();
        execute_worker_tool_calls(
            &cfg,
            tool_calls,
            &mut messages,
            &mut policy,
            &mut ops,
            &mut tool_errors,
            DEFAULT_READ_ONLY_TOOL_CONCURRENCY,
        )
        .await
        .expect("parallel read-only batch should succeed");
        let elapsed = started.elapsed();

        assert!(
            elapsed < std::time::Duration::from_millis(180),
            "expected 4x 80ms read-only calls to finish under 180ms concurrently, took {elapsed:?}"
        );
        assert_eq!(mock.max_concurrent_reads.load(Ordering::SeqCst), 4);
        assert_eq!(ops, 0);
        assert_eq!(tool_errors, 0);
        assert_eq!(messages.len(), 2 + 4 + 1);
    }

    #[tokio::test]
    async fn parallel_read_only_batch_preserves_order_when_later_calls_finish_first() {
        let mut inner = ParallelToolMockBackend::new(std::time::Duration::from_millis(10));
        inner
            .per_ms_read_delay
            .insert(1000, std::time::Duration::from_millis(100));
        inner
            .per_ms_read_delay
            .insert(2000, std::time::Duration::from_millis(70));
        inner
            .per_ms_read_delay
            .insert(3000, std::time::Duration::from_millis(35));
        inner
            .per_ms_read_delay
            .insert(4000, std::time::Duration::from_millis(5));
        let mock = Arc::new(crate::test_support::TestBackendAdapter::new(inner));
        let backend: Arc<dyn SolarisBackend> = mock.clone();
        let openrouter = OpenRouterClient::new(crate::openrouter::OpenRouterConfig::default());
        let cancel = CancellationToken::new();
        let ops_counter = Arc::new(AtomicU32::new(0));
        let cfg = make_test_worker_cfg(
            &backend,
            &openrouter,
            &cancel,
            &ops_counter,
            AgentRole::Grade,
            &["fx"],
        );
        let mut policy = WorkerPolicy::Specialist {
            programmatic_visuals: false,
            target_duration_sec: 10.0,
            coverage_nudges: 0,
        };
        let mut messages = vec![
            ChatMessage::system_cached("sys"),
            ChatMessage::user_text_cached("usr"),
        ];
        let mut ops = 0u32;
        let mut tool_errors = 0u32;
        let tool_calls = vec![
            make_tool_call(
                "call_1",
                "preview_capture_frame",
                json!({"project_id": "p1", "time_sec": 1.0}),
            ),
            make_tool_call(
                "call_2",
                "preview_capture_frame",
                json!({"project_id": "p1", "time_sec": 2.0}),
            ),
            make_tool_call(
                "call_3",
                "preview_capture_frame",
                json!({"project_id": "p1", "time_sec": 3.0}),
            ),
            make_tool_call(
                "call_4",
                "preview_capture_frame",
                json!({"project_id": "p1", "time_sec": 4.0}),
            ),
        ];

        execute_worker_tool_calls(
            &cfg,
            tool_calls,
            &mut messages,
            &mut policy,
            &mut ops,
            &mut tool_errors,
            DEFAULT_READ_ONLY_TOOL_CONCURRENCY,
        )
        .await
        .expect("out-of-order completion batch should succeed");

        let tool_msgs = &messages[2..6];
        let ids: Vec<&str> = tool_msgs
            .iter()
            .map(|m| m.tool_call_id.as_deref().unwrap())
            .collect();
        assert_eq!(ids, vec!["call_1", "call_2", "call_3", "call_4"]);

        let times: Vec<f64> = tool_msgs
            .iter()
            .map(|m| {
                let text = m.content.as_ref().unwrap().as_text();
                let v: serde_json::Value = serde_json::from_str(&text).unwrap();
                assert_eq!(v["ok"], true);
                v["data"]["time_sec"].as_f64().unwrap()
            })
            .collect();
        assert_eq!(times, vec![1.0, 2.0, 3.0, 4.0]);

        let img_urls = extract_image_urls(&messages[6]);
        assert_eq!(
            img_urls,
            vec![
                "data:image/png;base64,frame_1000",
                "data:image/png;base64,frame_2000",
                "data:image/png;base64,frame_3000",
                "data:image/png;base64,frame_4000",
            ]
        );

        let log_msgs: Vec<String> = mock
            .logs
            .lock()
            .unwrap()
            .iter()
            .map(|l| l.message.clone())
            .collect();
        assert_eq!(log_msgs.len(), 4);
        assert!(log_msgs[0].contains("1.00s"));
        assert!(log_msgs[1].contains("2.00s"));
        assert!(log_msgs[2].contains("3.00s"));
        assert!(log_msgs[3].contains("4.00s"));
    }

    #[tokio::test]
    async fn mixed_read_mutate_read_enforces_strict_mutation_barrier() {
        let mut inner = ParallelToolMockBackend::new(std::time::Duration::from_millis(50));
        inner.mutate_delay = std::time::Duration::from_millis(30);
        let mock = Arc::new(crate::test_support::TestBackendAdapter::new(inner));
        let backend: Arc<dyn SolarisBackend> = mock.clone();
        let openrouter = OpenRouterClient::new(crate::openrouter::OpenRouterConfig::default());
        let cancel = CancellationToken::new();
        let ops_counter = Arc::new(AtomicU32::new(0));
        let cfg = make_test_worker_cfg(
            &backend,
            &openrouter,
            &cancel,
            &ops_counter,
            AgentRole::Grade,
            &["fx"],
        );
        let mut policy = WorkerPolicy::Specialist {
            programmatic_visuals: false,
            target_duration_sec: 10.0,
            coverage_nudges: 0,
        };
        let mut messages = vec![
            ChatMessage::system_cached("sys"),
            ChatMessage::user_text_cached("usr"),
        ];
        let mut ops = 0u32;
        let mut tool_errors = 0u32;
        let tool_calls = vec![
            make_tool_call(
                "r1",
                "preview_capture_frame",
                json!({"project_id": "p1", "time_sec": 1.0}),
            ),
            make_tool_call(
                "r2",
                "preview_capture_frame",
                json!({"project_id": "p1", "time_sec": 2.0}),
            ),
            make_tool_call(
                "m1",
                "color_set_grade",
                json!({"project_id": "p1", "contrast": 1.1}),
            ),
            make_tool_call(
                "r3",
                "preview_capture_frame",
                json!({"project_id": "p1", "time_sec": 3.0}),
            ),
            make_tool_call(
                "r4",
                "preview_capture_frame",
                json!({"project_id": "p1", "time_sec": 4.0}),
            ),
        ];

        execute_worker_tool_calls(
            &cfg,
            tool_calls,
            &mut messages,
            &mut policy,
            &mut ops,
            &mut tool_errors,
            DEFAULT_READ_ONLY_TOOL_CONCURRENCY,
        )
        .await
        .expect("mixed read-mutate-read turn should succeed");

        assert!(
            !mock.overlap_with_mutation.load(Ordering::SeqCst),
            "read-only tool overlapped with mutating tool"
        );
        assert_eq!(mock.max_concurrent_reads.load(Ordering::SeqCst), 2);
        assert_eq!(ops, 1);
        assert_eq!(ops_counter.load(Ordering::SeqCst), 1);
        assert_eq!(tool_errors, 0);

        let events = mock.events.lock().unwrap().clone();
        let pos = |needle: &str| {
            events
                .iter()
                .position(|e| e == needle)
                .unwrap_or_else(|| panic!("missing event {needle} in {events:?}"))
        };
        assert!(pos("read_end:1000") < pos("mutate_start"));
        assert!(pos("read_end:2000") < pos("mutate_start"));
        assert!(pos("mutate_end") < pos("read_start:3000"));
        assert!(pos("mutate_end") < pos("read_start:4000"));

        let ids: Vec<&str> = messages[2..7]
            .iter()
            .map(|m| m.tool_call_id.as_deref().unwrap())
            .collect();
        assert_eq!(ids, vec!["r1", "r2", "m1", "r3", "r4"]);
        assert_eq!(
            extract_image_urls(&messages[7]),
            vec![
                "data:image/png;base64,frame_1000",
                "data:image/png;base64,frame_2000",
                "data:image/png;base64,frame_3000",
                "data:image/png;base64,frame_4000",
            ]
        );
    }

    #[tokio::test]
    async fn validation_and_runtime_errors_preserve_payloads_without_blocking_siblings() {
        let mut inner = ParallelToolMockBackend::new(std::time::Duration::from_millis(60));
        inner.fail_read_ms.insert(2000);
        let mock = Arc::new(crate::test_support::TestBackendAdapter::new(inner));
        let backend: Arc<dyn SolarisBackend> = mock.clone();
        let openrouter = OpenRouterClient::new(crate::openrouter::OpenRouterConfig::default());
        let cancel = CancellationToken::new();
        let ops_counter = Arc::new(AtomicU32::new(0));
        let cfg = make_test_worker_cfg(
            &backend,
            &openrouter,
            &cancel,
            &ops_counter,
            AgentRole::Grade,
            &["fx"],
        );
        let mut policy = WorkerPolicy::Specialist {
            programmatic_visuals: false,
            target_duration_sec: 10.0,
            coverage_nudges: 0,
        };
        let mut messages = vec![
            ChatMessage::system_cached("sys"),
            ChatMessage::user_text_cached("usr"),
        ];
        let mut ops = 0u32;
        let mut tool_errors = 0u32;
        let tool_calls = vec![
            make_tool_call(
                "c0",
                "preview_capture_frame",
                json!({"project_id": "p1", "time_sec": 1.0}),
            ),
            make_raw_tool_call("c1", "preview_capture_frame", "{malformed"),
            make_tool_call(
                "c2",
                "timeline_place_clip",
                json!({"project_id": "p1", "track_id": "v1"}),
            ),
            make_tool_call(
                "c3",
                "preview_capture_frame",
                json!({"project_id": "p1", "time_sec": 2.0}),
            ),
            make_tool_call(
                "c4",
                "preview_capture_frame",
                json!({"project_id": "p1", "time_sec": 3.0}),
            ),
        ];

        execute_worker_tool_calls(
            &cfg,
            tool_calls,
            &mut messages,
            &mut policy,
            &mut ops,
            &mut tool_errors,
            DEFAULT_READ_ONLY_TOOL_CONCURRENCY,
        )
        .await
        .expect("errors in individual calls should not fail the turn");

        assert_eq!(tool_errors, 3);
        assert_eq!(ops, 0);
        assert!(
            mock.max_concurrent_reads.load(Ordering::SeqCst) >= 2,
            "pre-validation errors must not block sibling read-only calls from running concurrently"
        );

        let parse_reply = |idx: usize| -> serde_json::Value {
            let text = messages[2 + idx].content.as_ref().unwrap().as_text();
            serde_json::from_str(&text).unwrap()
        };
        assert_eq!(messages[2].tool_call_id.as_deref(), Some("c0"));
        assert_eq!(parse_reply(0)["ok"], true);

        assert_eq!(messages[3].tool_call_id.as_deref(), Some("c1"));
        assert_eq!(parse_reply(1)["ok"], false);
        assert!(
            parse_reply(1)["error"]
                .as_str()
                .unwrap()
                .starts_with("invalid tool JSON arguments:")
        );

        assert_eq!(messages[4].tool_call_id.as_deref(), Some("c2"));
        assert_eq!(parse_reply(2)["ok"], false);
        assert_eq!(
            parse_reply(2)["error"].as_str().unwrap(),
            "role Grade is not permitted to invoke tool 'timeline.place_clip'"
        );

        assert_eq!(messages[5].tool_call_id.as_deref(), Some("c3"));
        assert_eq!(parse_reply(3)["ok"], false);
        assert!(
            parse_reply(3)["error"]
                .as_str()
                .unwrap()
                .contains("frame failed at 2.00s")
        );

        assert_eq!(messages[6].tool_call_id.as_deref(), Some("c4"));
        assert_eq!(parse_reply(4)["ok"], true);

        assert_eq!(
            extract_image_urls(&messages[7]),
            vec![
                "data:image/png;base64,frame_1000",
                "data:image/png;base64,frame_3000",
            ]
        );

        // Also verify WorkerPolicy::Scene allowlist pre-validation produces exact error payload.
        let scene = SceneSpec {
            scene_index: 1,
            title: "Intro".into(),
            start_sec: 0.0,
            duration_sec: 3.0,
            ..SceneSpec::default()
        };
        let scene_cfg = make_test_worker_cfg(
            &backend,
            &openrouter,
            &cancel,
            &ops_counter,
            AgentRole::Gfx,
            &["g1"],
        );
        let mut scene_policy = WorkerPolicy::Scene {
            clip_id: "gfx-s01".to_string(),
            scene: &scene,
            placed_scene: false,
            preflight_needs_fix: false,
            preflight_fixes_attempted: 0,
        };
        let mut scene_msgs = Vec::new();
        let mut scene_ops = 0u32;
        let mut scene_errs = 0u32;
        execute_worker_tool_calls(
            &scene_cfg,
            vec![make_tool_call(
                "sc1",
                "preview_capture_frame",
                json!({"project_id": "p1", "time_sec": 1.0}),
            )],
            &mut scene_msgs,
            &mut scene_policy,
            &mut scene_ops,
            &mut scene_errs,
            DEFAULT_READ_ONLY_TOOL_CONCURRENCY,
        )
        .await
        .expect("scene disallowed tool should record error without aborting");
        assert_eq!(scene_errs, 1);
        let scene_reply: serde_json::Value =
            serde_json::from_str(&scene_msgs[0].content.as_ref().unwrap().as_text()).unwrap();
        assert_eq!(scene_reply["ok"], false);
        assert_eq!(
            scene_reply["error"].as_str().unwrap(),
            "scene micro-agent 'grade-01' is not permitted to invoke tool 'preview.capture_frame'"
        );
    }

    #[tokio::test]
    async fn cancellation_token_interrupts_inflight_read_only_batch() {
        let mock = Arc::new(crate::test_support::TestBackendAdapter::new(
            ParallelToolMockBackend::new(std::time::Duration::from_millis(500)),
        ));
        let backend: Arc<dyn SolarisBackend> = mock.clone();
        let openrouter = OpenRouterClient::new(crate::openrouter::OpenRouterConfig::default());
        let cancel = CancellationToken::new();
        let cancel_clone = cancel.clone();
        let ops_counter = Arc::new(AtomicU32::new(0));
        let cfg = make_test_worker_cfg(
            &backend,
            &openrouter,
            &cancel,
            &ops_counter,
            AgentRole::Grade,
            &["fx"],
        );
        let mut policy = WorkerPolicy::Specialist {
            programmatic_visuals: false,
            target_duration_sec: 10.0,
            coverage_nudges: 0,
        };
        let mut messages = Vec::new();
        let mut ops = 0u32;
        let mut tool_errors = 0u32;
        let tool_calls = vec![
            make_tool_call(
                "c1",
                "preview_capture_frame",
                json!({"project_id": "p1", "time_sec": 1.0}),
            ),
            make_tool_call(
                "c2",
                "preview_capture_frame",
                json!({"project_id": "p1", "time_sec": 2.0}),
            ),
            make_tool_call(
                "c3",
                "preview_capture_frame",
                json!({"project_id": "p1", "time_sec": 3.0}),
            ),
            make_tool_call(
                "c4",
                "preview_capture_frame",
                json!({"project_id": "p1", "time_sec": 4.0}),
            ),
        ];

        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(35)).await;
            cancel_clone.cancel();
        });

        let started = std::time::Instant::now();
        let err = execute_worker_tool_calls(
            &cfg,
            tool_calls,
            &mut messages,
            &mut policy,
            &mut ops,
            &mut tool_errors,
            DEFAULT_READ_ONLY_TOOL_CONCURRENCY,
        )
        .await
        .expect_err("cancelled read-only batch must return AgentError::Cancelled");
        let elapsed = started.elapsed();

        assert!(matches!(err, AgentError::Cancelled), "got {err:?}");
        assert!(
            elapsed < std::time::Duration::from_millis(250),
            "cancellation should abort promptly, took {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn benchmark_read_only_batch_k4_achieves_at_least_2_5x_speedup_over_sequential() {
        let per_call_delay = std::time::Duration::from_millis(80);
        let openrouter = OpenRouterClient::new(crate::openrouter::OpenRouterConfig::default());
        let cancel = CancellationToken::new();
        let make_calls = || {
            vec![
                make_tool_call(
                    "k1",
                    "preview_capture_frame",
                    json!({"project_id": "p1", "time_sec": 1.0}),
                ),
                make_tool_call(
                    "k2",
                    "preview_capture_frame",
                    json!({"project_id": "p1", "time_sec": 2.0}),
                ),
                make_tool_call(
                    "k3",
                    "preview_capture_frame",
                    json!({"project_id": "p1", "time_sec": 3.0}),
                ),
                make_tool_call(
                    "k4",
                    "preview_capture_frame",
                    json!({"project_id": "p1", "time_sec": 4.0}),
                ),
            ]
        };

        // Before: sequential execution (concurrency = 1).
        let seq_backend: Arc<dyn SolarisBackend> =
            Arc::new(crate::test_support::TestBackendAdapter::new(
                ParallelToolMockBackend::new(per_call_delay),
            ));
        let seq_ops_counter = Arc::new(AtomicU32::new(0));
        let seq_cfg = make_test_worker_cfg(
            &seq_backend,
            &openrouter,
            &cancel,
            &seq_ops_counter,
            AgentRole::Grade,
            &["fx"],
        );
        let mut seq_policy = WorkerPolicy::Specialist {
            programmatic_visuals: false,
            target_duration_sec: 10.0,
            coverage_nudges: 0,
        };
        let mut seq_messages = Vec::new();
        let (mut seq_ops, mut seq_errs) = (0u32, 0u32);
        let seq_start = std::time::Instant::now();
        execute_worker_tool_calls(
            &seq_cfg,
            make_calls(),
            &mut seq_messages,
            &mut seq_policy,
            &mut seq_ops,
            &mut seq_errs,
            1,
        )
        .await
        .unwrap();
        let seq_elapsed = seq_start.elapsed();

        // After: parallel bounded read-only batch execution (concurrency = 4).
        let par_backend: Arc<dyn SolarisBackend> =
            Arc::new(crate::test_support::TestBackendAdapter::new(
                ParallelToolMockBackend::new(per_call_delay),
            ));
        let par_ops_counter = Arc::new(AtomicU32::new(0));
        let par_cfg = make_test_worker_cfg(
            &par_backend,
            &openrouter,
            &cancel,
            &par_ops_counter,
            AgentRole::Grade,
            &["fx"],
        );
        let mut par_policy = WorkerPolicy::Specialist {
            programmatic_visuals: false,
            target_duration_sec: 10.0,
            coverage_nudges: 0,
        };
        let mut par_messages = Vec::new();
        let (mut par_ops, mut par_errs) = (0u32, 0u32);
        let par_start = std::time::Instant::now();
        execute_worker_tool_calls(
            &par_cfg,
            make_calls(),
            &mut par_messages,
            &mut par_policy,
            &mut par_ops,
            &mut par_errs,
            DEFAULT_READ_ONLY_TOOL_CONCURRENCY,
        )
        .await
        .unwrap();
        let par_elapsed = par_start.elapsed();

        let speedup = seq_elapsed.as_secs_f64() / par_elapsed.as_secs_f64().max(1e-6);
        eprintln!(
            "BENCH_READ_ONLY_BATCH (K=4, delay=80ms): sequential={:.1}ms, parallel={:.1}ms, speedup={speedup:.2}x",
            seq_elapsed.as_secs_f64() * 1000.0,
            par_elapsed.as_secs_f64() * 1000.0,
        );
        assert_eq!(seq_messages.len(), par_messages.len());
        assert_eq!(seq_errs, 0);
        assert_eq!(par_errs, 0);
        assert!(
            speedup >= 2.5,
            "expected >= 2.5x speedup for K=4 read-only calls, got {speedup:.2}x (seq={seq_elapsed:?}, par={par_elapsed:?})"
        );
    }

    fn benchmark_project_and_docs() -> (
        Project,
        BrandPlaybook,
        Vec<SavedCodeAsset>,
        DirectorPlan,
        Vec<serde_json::Value>,
    ) {
        use solaris_core_ir::{
            AspectPreset, MediaAsset, MediaIntelligenceManifest, MediaKind, TimeSpan,
            TranscriptWord, starter_code_assets,
        };

        let mut project =
            Project::new_default("Benchmark Swarm Project", AspectPreset::Vertical9x16);
        for idx in 0..6 {
            project.media_pool.push(MediaAsset {
                id: format!("media-{idx}"),
                name: format!("camera-roll-{idx}.mp4"),
                path: format!("/tmp/camera-roll-{idx}.mp4"),
                kind: MediaKind::Video,
                role_hint: if idx == 0 { "a_roll" } else { "b_roll" }.to_string(),
                added_at: chrono::Utc::now(),
                intelligence: MediaIntelligenceManifest {
                    width: Some(1920),
                    height: Some(1080),
                    fps: Some(30.0),
                    codec: Some("h264".to_string()),
                    color_space: Some("bt709".to_string()),
                    default_reframe: None,
                    duration_sec: 120.0,
                    has_audio: true,
                    is_log_footage: idx % 2 == 0,
                    integrated_lufs: Some(-16.5),
                    silences: (0..80)
                        .map(|s| TimeSpan {
                            start_sec: s as f64 * 1.4,
                            end_sec: s as f64 * 1.4 + 0.35,
                        })
                        .collect(),
                    beats: (0..80).map(|b| b as f64 * 0.5).collect(),
                    scene_cuts: (0..60).map(|c| c as f64 * 1.8).collect(),
                    transcript: (0..300)
                        .map(|w| TranscriptWord {
                            word: format!("word{w}"),
                            start_sec: w as f64 * 0.3,
                            end_sec: w as f64 * 0.3 + 0.2,
                        })
                        .collect(),
                    ..Default::default()
                }
                .into(),
            });
        }

        let brand = BrandPlaybook::solaris_default();
        let assets = starter_code_assets();
        let director_plan = DirectorPlan {
            burned_in_subtitles: true,
            burned_in_subtitle_region: "bottom 15%".to_string(),
            subject_safe_regions: "center-face 30%..65%".to_string(),
            footage_palette: vec!["#1A0E0E".to_string(), "#F05A00".to_string()],
            ..DirectorPlan::default()
        };
        let docs: Vec<serde_json::Value> = (0..3)
            .map(|d| {
                json!({
                    "id": format!("doc-{d}"),
                    "name": format!("script-{d}.md"),
                    "excerpt": "A".repeat(3000),
                })
            })
            .collect();

        (project, brand, assets, director_plan, docs)
    }

    /// Reconstructs the pre-projection (unscoped) worker user_prompt for deterministic comparison.
    #[allow(clippy::too_many_arguments)]
    fn build_unscoped_baseline_worker_prompt(
        instruction: &str,
        programmatic_visuals: bool,
        target_duration_sec: f64,
        project: &Project,
        brand: &BrandPlaybook,
        assets: &[SavedCodeAsset],
        director_plan: Option<&DirectorPlan>,
        attached_documents: &[serde_json::Value],
    ) -> serde_json::Value {
        let compact_media = crate::media_summary::summarize_media_pool(
            &project.media_pool,
            crate::media_summary::MediaSummaryPreset::Worker,
        );
        let compact_tracks: Vec<serde_json::Value> = project
            .tracks
            .iter()
            .filter(|t| !t.clips.is_empty())
            .map(|t| {
                let clips: Vec<serde_json::Value> = t
                    .clips
                    .iter()
                    .map(|c| {
                        json!({
                            "id": c.id,
                            "label": c.label,
                            "start_sec": c.start_sec,
                            "duration_sec": c.duration_sec,
                        })
                    })
                    .collect();
                json!({ "id": t.id, "code": t.code, "clips": clips })
            })
            .collect();
        let compact_assets: Vec<serde_json::Value> = assets
            .iter()
            .map(|a| {
                json!({
                    "id": a.id,
                    "name": a.name,
                    "default_duration_sec": a.default_duration_sec,
                    "default_props": a.default_props,
                })
            })
            .collect();
        let burned_in_subtitles = director_plan.is_some_and(|p| p.burned_in_subtitles);
        let burned_in_subtitle_region = director_plan
            .map(|p| p.burned_in_subtitle_region.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or("none");
        let subject_safe_regions = director_plan
            .map(|p| p.subject_safe_regions.as_str())
            .unwrap_or("");
        let footage_palette: Vec<String> = director_plan
            .map(|p| p.footage_palette.clone())
            .unwrap_or_default();

        json!({
            "task": instruction,
            "project_id": project.id,
            "production_mode": if programmatic_visuals { "programmatic_zero_asset" } else { "footage_edit" },
            "target_duration_sec": target_duration_sec,
            "canvas": project.canvas,
            "brand": brand_context_json(brand),
            "burned_in_subtitles": burned_in_subtitles,
            "burned_in_subtitle_region": burned_in_subtitle_region,
            "subject_safe_regions": subject_safe_regions,
            "footage_palette": footage_palette,
            "media_pool": compact_media,
            "attached_documents": attached_documents,
            "placed_tracks": compact_tracks,
            "saved_gfx_assets": compact_assets,
        })
    }

    #[test]
    fn worker_user_prompt_scopes_gfx_assets_documents_and_preserves_brief_fields() {
        let (project, brand, assets, director_plan, docs) = benchmark_project_and_docs();
        assert_eq!(assets.len(), 30, "expected 30 starter GFX assets");

        let non_gfx_roles = [
            AgentRole::Razor,
            AgentRole::BRoll,
            AgentRole::Grade,
            AgentRole::Caps,
            AgentRole::Mix,
        ];
        for role in non_gfx_roles {
            let prompt = build_worker_user_prompt(
                role,
                "execute role task",
                false,
                30.0,
                &project,
                &brand,
                &assets,
                Some(&director_plan),
                Some(&docs),
            );
            let obj = prompt.as_object().unwrap();
            assert!(
                !obj.contains_key("saved_gfx_assets"),
                "{role:?} must omit saved_gfx_assets"
            );
            assert_eq!(obj["burned_in_subtitles"], true);
            assert_eq!(obj["subject_safe_regions"], "center-face 30%..65%");
            assert_eq!(obj["footage_palette"], json!(["#1A0E0E", "#F05A00"]));
        }

        // Grade and Mix omit attached_documents; Razor, BRoll, Caps, Gfx include it.
        for role in [AgentRole::Grade, AgentRole::Mix] {
            assert!(!role_uses_attached_documents(role));
            let prompt = build_worker_user_prompt(
                role,
                "execute role task",
                false,
                30.0,
                &project,
                &brand,
                &assets,
                Some(&director_plan),
                Some(&docs),
            );
            assert!(
                !prompt
                    .as_object()
                    .unwrap()
                    .contains_key("attached_documents"),
                "{role:?} must omit attached_documents"
            );
        }
        for role in [
            AgentRole::Razor,
            AgentRole::BRoll,
            AgentRole::Caps,
            AgentRole::Gfx,
        ] {
            assert!(role_uses_attached_documents(role));
            let prompt = build_worker_user_prompt(
                role,
                "execute role task",
                false,
                30.0,
                &project,
                &brand,
                &assets,
                Some(&director_plan),
                Some(&docs),
            );
            assert_eq!(
                prompt["attached_documents"].as_array().unwrap().len(),
                3,
                "{role:?} must include attached_documents"
            );
        }

        // Gfx includes compact saved_gfx_assets with category and without default_props, and retains scene_cuts.
        let gfx_prompt = build_worker_user_prompt(
            AgentRole::Gfx,
            "add overlays",
            false,
            30.0,
            &project,
            &brand,
            &assets,
            Some(&director_plan),
            Some(&docs),
        );
        let gfx_assets = gfx_prompt["saved_gfx_assets"].as_array().unwrap();
        assert_eq!(gfx_assets.len(), 30);
        for item in gfx_assets {
            let obj = item.as_object().unwrap();
            assert!(obj.contains_key("id"));
            assert!(obj.contains_key("name"));
            assert!(obj.contains_key("category"));
            assert!(obj.contains_key("default_duration_sec"));
            assert!(
                !obj.contains_key("default_props"),
                "Gfx inline saved_gfx_assets must omit default_props"
            );
        }
        assert!(
            gfx_prompt["media_pool"][0]
                .as_object()
                .unwrap()
                .contains_key("scene_cuts"),
            "Gfx must retain scene_cuts for cut-aligned overlay timing"
        );

        // Grade retains scene_cuts as well.
        let grade_prompt = build_worker_user_prompt(
            AgentRole::Grade,
            "grade footage",
            false,
            30.0,
            &project,
            &brand,
            &assets,
            Some(&director_plan),
            Some(&docs),
        );
        assert!(
            grade_prompt["media_pool"][0]
                .as_object()
                .unwrap()
                .contains_key("scene_cuts"),
            "Grade must retain scene_cuts"
        );

        // On-demand context note mentions media_get_manifest for all roles and assets_search for Gfx.
        assert!(worker_on_demand_context_note(AgentRole::Gfx).contains("media_get_manifest"));
        assert!(worker_on_demand_context_note(AgentRole::Gfx).contains("assets_search"));
        assert!(worker_on_demand_context_note(AgentRole::Grade).contains("media_get_manifest"));
        assert!(!worker_on_demand_context_note(AgentRole::Grade).contains("assets_search"));
    }

    #[test]
    fn role_scoped_worker_prompts_measurably_reduce_bytes_across_6_worker_swarm() {
        let (project, brand, assets, director_plan, docs) = benchmark_project_and_docs();
        let roles = [
            AgentRole::Razor,
            AgentRole::BRoll,
            AgentRole::Grade,
            AgentRole::Caps,
            AgentRole::Gfx,
            AgentRole::Mix,
        ];

        let mut total_before_bytes = 0usize;
        let mut total_after_bytes = 0usize;

        for role in roles {
            let before_bytes = build_unscoped_baseline_worker_prompt(
                "Execute specialist edit on assigned tracks",
                false,
                30.0,
                &project,
                &brand,
                &assets,
                Some(&director_plan),
                &docs,
            )
            .to_string()
            .len();

            let after_bytes = build_worker_user_prompt(
                role,
                "Execute specialist edit on assigned tracks",
                false,
                30.0,
                &project,
                &brand,
                &assets,
                Some(&director_plan),
                Some(&docs),
            )
            .to_string()
            .len();

            let reduction_pct = (1.0 - (after_bytes as f64 / before_bytes as f64)) * 100.0;
            eprintln!(
                "role={role:?}: before={before_bytes} B (~{} tok), after={after_bytes} B (~{} tok), reduction={reduction_pct:.1}%",
                before_bytes / 4,
                after_bytes / 4,
            );

            assert!(
                after_bytes < before_bytes,
                "expected {role:?} user_prompt bytes to decrease (before={before_bytes}, after={after_bytes})"
            );
            // Non-graphics roles drop saved_gfx_assets + role-irrelevant fields; require meaningful savings.
            if role != AgentRole::Gfx {
                assert!(
                    reduction_pct >= 15.0,
                    "expected >= 15% reduction for non-graphics role {role:?}, got {reduction_pct:.1}%"
                );
            } else {
                assert!(
                    reduction_pct >= 50.0,
                    "expected >= 50% reduction for Gfx role, got {reduction_pct:.1}%"
                );
            }

            total_before_bytes += before_bytes;
            total_after_bytes += after_bytes;
        }

        let total_reduction_pct =
            (1.0 - (total_after_bytes as f64 / total_before_bytes as f64)) * 100.0;
        eprintln!(
            "6-worker swarm total: before={total_before_bytes} B (~{} tok), after={total_after_bytes} B (~{} tok), reduction={total_reduction_pct:.1}%",
            total_before_bytes / 4,
            total_after_bytes / 4,
        );
        assert!(
            total_reduction_pct >= 55.0,
            "expected >= 55% total 6-worker swarm prompt byte reduction, got {total_reduction_pct:.1}%"
        );
    }
}
