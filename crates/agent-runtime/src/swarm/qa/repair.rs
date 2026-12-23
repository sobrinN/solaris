use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::AtomicU32;

use chrono::Utc;
use futures_util::future::join_all;
use serde::Deserialize;
use serde_json::json;
use solaris_core_ir::{
    AgentRole, BrandPlaybook, Clip, ClipKind, LogEntry, LogLevel, Project, QaCheckItem, QaSeverity,
    TimelineCommand, TrackKind,
};
use tokio_util::sync::CancellationToken;

use crate::backend::SolarisBackend;
use crate::lint::lint_gfx_html;
use crate::openrouter::{
    ChatMessage, ChatRequest, ContentPart, MediaUrlRef, OpenRouterClient, ProviderPreferences,
    ReasoningConfig,
};
use crate::swarm::llm::{route_models, strip_json_fence};

use super::apply_locked_op_tracks;
use super::vision::{CapturedClipFrame, VisionClipFix};

const MAX_REPAIR_CLIPS_PER_PASS: usize = 7;
const REPAIR_MAX_TOKENS: u32 = 8192;

const PROGRAMMATIC_REPAIR_SYSTEM_PROMPT: &str = "You are Solaris Visual QA Repair Specialist. Fix ONLY the reported visual defects on this single programmatic G1 HTML/CSS/SVG/GSAP scene while preserving its language, core message, timing (`data-duration`), and visual cohesion.\n\
RULES:\n\
- Fix every reported overlap, clipped label, edge cutoff, layout imbalance, bottom void, empty node ring, low-contrast disclaimer, or redundant copy.\n\
- Follow `layout_band_rule` from the user JSON. When fixing a bottom-half void or safe-zone overflow without T1 captions, switch the stage container to a 3-zone CSS Grid (`display:grid;grid-template-rows:auto 1fr auto;row-gap:2vh;align-items:center;padding:7vh 5vw 13vh;box-sizing:border-box;`) so Header, Hero (`1fr`), and Bottom Callout/Legend fill `7vh..87vh` (strictly inside `6vh..88vh`) evenly with `>= 18px` vertical clearance between `header`/`.sub` and `.hero`. NEVER force `height:100%` stretch on tall `.hero` cards or apply `scale > 1.0` to a full-height card (which pushes the card upward into `header`/`.sub`).\n\
- GSAP ENTRANCE TIMING VS. EMPTY SPACE (CRITICAL): The attached screenshot was captured at `captured_local_time_sec` (local time inside `data-duration`). Whenever the screenshot shows empty space inside a card or a blank lower stage even though DOM elements exist in `current_inline_html` (output panels, checkmarks, pills, footers), inspect their GSAP entrance timestamps FIRST. If any core/footer element is still at `opacity: 0` at `captured_local_time_sec` (e.g. starting at `2.15s..2.75s` on a `4.0s` clip), tighten and overlap the GSAP timeline so ALL core + footer elements finish entering by `<= 45%` of `duration_sec` (max `~1.8s`) instead of stretching the card height or adding redundant DOM blocks.\n\
- CSS SCOPING FOR BACKGROUND SVGs (CRITICAL): NEVER write a descendant selector like `.funnel svg { position: absolute; inset: 0; width: 100%; height: 100%; }` when nested icon `<svg>` elements exist inside that container — GSAP transforms make child cards containing blocks and stretch every icon `<svg>` directly over the card text! ALWAYS target backdrop SVGs with a direct-child selector (`.funnel > svg`) or an explicit class (`.funnel-bg`).\n\
- FLOW-POSITIONED BADGES & SEALS: NEVER hang a circular seal or badge off a giant headline with `position: absolute` and negative `right`/`top` offsets in 9:16 portrait — place badges in normal Flex/Grid flow (above the headline in the eyebrow row or inline with explicit `gap`) so headline-badge collision is impossible. Keep decorative rings/radars behind foreground pills subtle (`opacity <= 0.35`) and remove high-contrast accent dots that touch pill/card edges.\n\
- SVG & DIAGRAM ANTI-COLLISION & CENTERING: NEVER leave a cyan/accent dot or circle sitting on top of text (like a central panel title). Move multi-word labels, risk cards, or callouts into clean HTML CSS Flex/Grid containers rather than cramped `<text x y>` over dense SVG paths. Keep short SVG labels cleanly outside node radii (`>= 16px` clearance), center hero diagrams symmetrically at `(W/2, H/2)`, and keep `>= 32px` inner padding inside enclosing shields/rings so labels never cross outlines. Whenever GSAP animates `rotation` or `scale` on an SVG element, ALWAYS specify explicit `svgOrigin: \"<cx> <cy>\"` matching the `viewBox` center so rotating globes/rings never swing off-center. Populate any empty placeholder node circle with a crisp linear icon or solid glowing core dot.\n\
- REMOVE any unsolicited scene/step counter badges (`01 / 06`, `02/06`, `ETAPA 02`, `PASSO 1`, `STEP 2`, `Scene 1/6`) and REMOVE any useless bottom loading/progress bars unless the defect explicitly asks to keep them.\n\
- Keep at least `16px` (`3vw`) padding inside cards/viewport so zero characters clip, keep secondary footers/disclaimers `>= 14px` CSS rendered size at `>= 0.70` ink opacity, and never let absolute-positioned badges overlap captions or headlines.\n\
- DETERMINISTIC DOM, MOTION & CONTRAST REPAIRS:\n\
  * When a defect includes `selector`, `fix_hint`, `suggested_color`, or `measured_ratio`, target that exact `selector` and use `suggested_color` (or darken/opaque the card backdrop) to pass WCAG 2.1 AA contrast (`4.5:1` normal / `3.0:1` large).\n\
  * `[text_below_floor]`: increase CSS `font-size` (to at least `min_authored_font_px` from the user JSON when `transform_scale < 1.0`) and avoid `scale < 1` transforms so `font-size * effectiveScale >= 14px` CSS on every readable text node.\n\
  * `[outside_safe_zone]`: reposition/resize the flagged element cleanly inside `5vw..95vw` horizontal and `6vh..88vh` vertical margins (or `6vh..62vh` if `T1` captions are active).\n\
  * `[dead_stretch]` / `[sweep_static]` / `[script_runtime_error]`: fix any JS errors, assign `window.__timelines = { main: tl };`, and ensure continuous deterministic GSAP motion spans `0.8s..duration_sec` (e.g. `strokeDashoffset` pulse, subtle `scale: 1 -> 1.03` drift, or centered `svgOrigin` rotation) so no `> 3.0s` window freezes motionless.\n\
  * `[rotation_pivot_drift]` / `[off_pivot_rotation]`: set explicit `svgOrigin: \"<cx> <cy>\"` matching the SVG `viewBox` or dial hub center (or `transform-origin: center center`) on rotating elements.\n\
  * Non-text contrast, cropped figures, repetitive cards & missing label beats: darken/outline low-contrast shapes against light backgrounds, expand viewBox/bottom padding so hero figures aren't cropped, differentiate repeated grid cards with distinct icons/scales, and explicitly visualize every action named in `label`.\n\
- Follow `brand_palette_note` from the user JSON (`--brand-*` variables when `lock_brand_palette` is true, or preserving custom scene colors with `--brand-font-*`).\n\
- Keep strict Solaris sandbox rules: root `<div class=\"clip\" data-start=\"0\" data-duration=\"<duration_sec from user JSON>\">`, full-canvas `position:fixed;inset:0;width:100vw;height:100vh;overflow:hidden;`, inline GSAP (`window.gsap`) ONLY, ZERO `<script src=...>`, ZERO `<link>`, ZERO external URLs/CDNs, ZERO `Math.random`/`Date.now`/`setInterval`/`setTimeout`/`requestAnimationFrame`/`fetch`.\n\
- Return ONLY a valid JSON object: {\"inline_html\": \"<complete repaired HTML>\"} (no markdown fences, no commentary).";

const FOOTAGE_OVERLAY_REPAIR_SYSTEM_PROMPT: &str = "You are Solaris Footage Overlay QA Repair Specialist. Fix ONLY the reported visual defects on this floating G1/T2 HTML/CSS/SVG/GSAP overlay that renders ON TOP OF real camera footage.\n\
RULES:\n\
- TRANSPARENT OVERLAY ONLY: ALWAYS keep `html, body { background: transparent !important; }` and a transparent outer container so the underlying video shows cleanly.\n\
- STRICTLY FORBIDDEN IN FOOTAGE MODE: NEVER use `width: 100vw`, `height: 100vh`, `100dvh`, `position: fixed; inset: 0`, full-canvas opaque/dark backdrops, or `padding: 43vh` (or huge vertical center-padding stacks) that cover the speaker or footage!\n\
- COMPACT SAFE-ZONE POSITIONING: Keep the overlay compact and anchored inside safe zones (headroom `6vh..22vh`, perimeter corners, or a clean lower-third slot clear of faces, eyes, hands, microphones, and `T1` captions / burned-in subtitles).\n\
- PRESERVE ORIGINAL COPY & PROPS: Preserve the original text/copy and resolve values from `clip_props` / `current_inline_html`. NEVER invent unrelated placeholder copy and NEVER leave literal `{{...}}` template braces in visible HTML.\n\
- DETERMINISTIC DOM, CONTRAST & SANDBOX FIXES:\n\
  * When a defect includes `selector`, `fix_hint`, `suggested_color`, or `measured_ratio`, target that exact `selector` and use `suggested_color` (or a crisp dark pill/card surface behind text) to pass WCAG 2.1 AA contrast.\n\
  * `[text_below_floor]`: keep readable text `>= 14px` CSS rendered size (when `transform_scale < 1.0`, author `font-size >= min_authored_font_px` from the user JSON so `font-size * transform_scale >= 14px`).\n\
  * `[outside_safe_zone]`: pull the compact overlay inside `5vw..95vw` and `6vh..88vh`.\n\
  * Scope any backdrop SVGs with `>` direct-child selectors, specify `svgOrigin` on rotating SVGs, and remove any unsolicited `01/06` counters or fake loading bars.\n\
  * Keep strict Solaris sandbox rules: root `<div class=\"clip\" data-start=\"0\" data-duration=\"<duration_sec from user JSON>\">`, inline GSAP (`window.gsap`) ONLY, ZERO `<script src=...>`, ZERO `<link>`, ZERO external URLs/CDNs, ZERO `Math.random`/`Date.now`/`setInterval`/`setTimeout`/`requestAnimationFrame`/`fetch`.\n\
- Return ONLY a valid JSON object: {\"inline_html\": \"<complete repaired HTML>\"} (no markdown fences, no commentary).";

#[derive(Debug, Deserialize)]
struct RepairedGfxPayload {
    #[serde(default, alias = "html", alias = "html_source")]
    inline_html: String,
}

#[derive(Debug, Clone)]
struct ClipRepairPlan {
    track_id: String,
    clip: Clip,
    current_html: String,
    defects: Vec<VisionClipFix>,
    captured_frame: Option<CapturedClipFrame>,
}

#[cfg(test)]
pub(super) fn filter_remaining_issue_fixes(clip_fixes: &[VisionClipFix]) -> Vec<VisionClipFix> {
    clip_fixes
        .iter()
        .filter(|f| f.severity.eq_ignore_ascii_case("issue") && !f.clip_id.trim().is_empty())
        .cloned()
        .collect()
}

fn group_actionable_fixes(
    project: &Project,
    clip_fixes: &[VisionClipFix],
    captured_by_clip: &HashMap<String, CapturedClipFrame>,
) -> Vec<ClipRepairPlan> {
    let mut overlay_tracks: Vec<_> = project
        .tracks
        .iter()
        .filter(|t| matches!(t.kind, TrackKind::Gfx | TrackKind::Text) && !t.muted && !t.locked)
        .collect();
    overlay_tracks.sort_by_key(|t| match t.id.as_str() {
        "g1" => 0,
        "t2" => 1,
        "t1" => 2,
        _ => 3,
    });
    if overlay_tracks.is_empty() {
        return Vec::new();
    }

    let mut by_clip: BTreeMap<String, Vec<VisionClipFix>> = BTreeMap::new();
    for fix in clip_fixes {
        let cid = fix.clip_id.trim();
        if cid.is_empty() {
            continue;
        }
        by_clip
            .entry(cid.to_string())
            .or_default()
            .push(fix.clone());
    }

    let mut plans = Vec::new();
    for (cid, defects) in by_clip {
        let Some((track_id, clip)) = overlay_tracks.iter().find_map(|track| {
            track
                .clips
                .iter()
                .find(|c| c.id == cid)
                .map(|c| (track.id.clone(), c))
        }) else {
            continue;
        };
        let ClipKind::Gfx { gfx } = &clip.payload else {
            continue;
        };
        let Some(html) = gfx
            .inline_html
            .as_deref()
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        plans.push(ClipRepairPlan {
            track_id,
            clip: clip.clone(),
            current_html: html.to_string(),
            defects,
            captured_frame: captured_by_clip.get(&cid).cloned(),
        });
    }

    // Prioritize clips with hard "issue" severity first, then by timeline order.
    plans.sort_by(|a, b| {
        let a_has_issue = a
            .defects
            .iter()
            .any(|d| d.severity.eq_ignore_ascii_case("issue"));
        let b_has_issue = b
            .defects
            .iter()
            .any(|d| d.severity.eq_ignore_ascii_case("issue"));
        b_has_issue
            .cmp(&a_has_issue)
            .then_with(|| a.clip.start_sec.total_cmp(&b.clip.start_sec))
    });
    plans.truncate(MAX_REPAIR_CLIPS_PER_PASS);
    plans
}

pub(super) fn extract_repaired_html(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // 1. JSON payload (`{"inline_html": "..."}` or fenced ```json)
    let json_candidate = strip_json_fence(trimmed);
    if let Ok(parsed) = serde_json::from_str::<RepairedGfxPayload>(json_candidate) {
        let html = parsed.inline_html.trim();
        if !html.is_empty() {
            return Some(html.to_string());
        }
    }

    // 2. Fenced ```html block
    if let Some(start) = trimmed.find("```html") {
        let after = &trimmed[start + "```html".len()..];
        let body = after
            .find("```")
            .map(|end| &after[..end])
            .unwrap_or(after)
            .trim();
        if !body.is_empty() {
            return Some(body.to_string());
        }
    }

    // 3. Raw HTML fallback — slice from the earliest <style>/<div tag through the last
    // closing </div>/</script> so leading or trailing LLM prose never leaks into frames.
    let start_idx = [trimmed.find("<style"), trimmed.find("<div")]
        .into_iter()
        .flatten()
        .min();
    if let Some(start) = start_idx {
        let from_tag = &trimmed[start..];
        let end_idx = [
            from_tag.rfind("</div>").map(|i| i + "</div>".len()),
            from_tag.rfind("</script>").map(|i| i + "</script>".len()),
            from_tag.rfind("</style>").map(|i| i + "</style>".len()),
        ]
        .into_iter()
        .flatten()
        .max();
        let candidate = end_idx
            .map(|end| &from_tag[..end])
            .unwrap_or(from_tag)
            .trim();
        if !candidate.is_empty() {
            return Some(candidate.to_string());
        }
    }

    None
}

pub(super) fn compute_min_authored_font_px(transform_scale: f64) -> u32 {
    if !transform_scale.is_finite() || transform_scale >= 1.0 {
        14
    } else {
        (14.0 / transform_scale.max(0.25)).ceil() as u32
    }
}

fn build_repair_user_payload(
    project: &Project,
    brand: Option<&BrandPlaybook>,
    plan: &ClipRepairPlan,
    repair_round: usize,
    has_video_clips: bool,
) -> serde_json::Value {
    let is_portrait = project.canvas.height > project.canvas.width;
    let has_captions = project.tracks.iter().any(|t| {
        t.kind == TrackKind::Text
            && !t.muted
            && t.clips
                .iter()
                .any(|c| matches!(c.payload, ClipKind::Caption { .. }))
    });
    let layout_band_rule = if !has_video_clips {
        match (is_portrait, has_captions) {
            (true, true) => {
                "VERTICAL 9:16 WITH T1 CAPTIONS ACTIVE: Keep ALL foreground content cleanly inside `6vh..62vh` so `64vh..76vh` stays clear for T1 captions, while extending ambient backdrop across `100vh`."
            }
            (true, false) => {
                "VERTICAL 9:16 WITHOUT T1 CAPTIONS: Distribute foreground cleanly across `8vh..84vh` with rich `100vh` ambient backdrop and zero bottom-half dead void."
            }
            (false, true) => {
                "WIDESCREEN/SQUARE WITH T1 CAPTIONS ACTIVE: Keep foreground cleanly inside `6vh..72vh` so `75vh..88vh` stays clear for T1 captions."
            }
            (false, false) => {
                "WIDESCREEN/SQUARE WITHOUT T1 CAPTIONS: Balance foreground across `8vh..88vh` with zero dead voids."
            }
        }
    } else if has_captions {
        "FOOTAGE OVERLAY WITH T1 CAPTIONS ACTIVE: Keep compact floating transparent overlay inside headroom (`6vh..22vh`), perimeter corners, or upper safe band clear of faces, hands, and T1 captions."
    } else {
        "FOOTAGE OVERLAY WITHOUT T1 CAPTIONS: Keep compact floating transparent overlay inside headroom (`6vh..22vh`), perimeter corners, or clean lower-third slot clear of faces, hands, and mics."
    };

    let brand_palette_note = if brand.is_some_and(|b| b.lock_brand_palette) {
        "Keep strict Brand Playbook CSS variables (`--brand-bg`, `--brand-surface`, `--brand-ink`, `--brand-accent`, `--brand-accent-secondary`, `--brand-font-display`, `--brand-font-body`) because `lock_brand_palette` is enabled."
    } else {
        "Keep typography bound to `var(--brand-font-display, Sora)` / `var(--brand-font-body, Sora)` while preserving any custom scene/footage colors."
    };

    let defects_json: Vec<serde_json::Value> = plan
        .defects
        .iter()
        .map(|d| {
            json!({
                "severity": d.severity,
                "defect": d.defect,
                "fix_instruction": d.fix_instruction,
                "selector": d.selector,
                "fix_hint": d.fix_hint,
                "suggested_color": d.suggested_color,
                "measured_ratio": d.measured_ratio,
            })
        })
        .collect();

    let clip_props = match &plan.clip.payload {
        ClipKind::Gfx { gfx } => gfx.props.clone(),
        _ => json!({}),
    };
    let transform_scale = if plan.clip.transform.scale.is_finite() {
        plan.clip.transform.scale
    } else {
        1.0
    };
    let min_authored_font_px = compute_min_authored_font_px(transform_scale);

    let mut payload_obj = json!({
        "clip_id": plan.clip.id,
        "track_id": plan.track_id,
        "label": plan.clip.label,
        "duration_sec": plan.clip.duration_sec,
        "transform_scale": transform_scale,
        "min_authored_font_px": min_authored_font_px,
        "captured_local_time_sec": plan.captured_frame.as_ref().map(|f| f.local_time_sec),
        "production_mode": if !has_video_clips { "programmatic_zero_asset" } else { "footage_edit" },
        "canvas": project.canvas,
        "has_active_captions": has_captions,
        "layout_band_rule": layout_band_rule,
        "brand_palette_note": brand_palette_note,
        "lock_brand_palette": brand.is_some_and(|b| b.lock_brand_palette),
        "brand_tokens": brand.map(|b| &b.tokens),
        "clip_props": clip_props,
        "repair_round": repair_round,
        "defects_to_fix": defects_json,
        "current_inline_html": plan.current_html,
    });
    if has_video_clips && let Some(obj) = payload_obj.as_object_mut() {
        obj.insert(
            "footage_overlay_instructions".to_string(),
            json!("FOOTAGE OVERLAY CONSTRAINTS: Do NOT use width: 100vw, height: 100vh, position: fixed; inset: 0, opaque full-canvas backdrops, or padding: 43vh center stacking. Keep html/body background: transparent !important, use compact safe-zone positioning clear of faces/hands/captions, and preserve the original copy from clip_props / current_inline_html with zero {{...}} placeholders."),
        );
    }
    if repair_round >= 2
        && let Some(obj) = payload_obj.as_object_mut()
    {
        let escalation_msg = if !has_video_clips {
            format!(
                "RETRY ROUND {repair_round} (CRITICAL): A previous repair pass STILL left the defect(s) shown in the attached screenshot. Do NOT make tiny pixel nudges (such as shifting right:-14vw to right:-17vw). Apply a structural CSS/HTML/GSAP fix: pull late GSAP entrance start times earlier so core and footer elements finish by <= 1.6s, add continuous GSAP mid-scene motion + `window.__timelines = {{ main: tl }}` for dead_stretch/sweep_static, bump font-size >= {min_authored_font_px}px (so rendered CSS >= 14px) for text_below_floor, pull edge elements inside 5vw..95vw for outside_safe_zone, remove height:100% / scale > 1 on overflowing cards, convert colliding position:absolute badges into CSS Flex/Grid flow, replace descendant .container svg selectors with .container > svg, and strengthen low-contrast illustration shapes."
            )
        } else {
            format!(
                "RETRY ROUND {repair_round} (CRITICAL): A previous footage-overlay repair STILL left the defect(s) shown in the attached screenshot. Keep the overlay compact and transparent (`background: transparent !important`, NO `100vw`, NO `100vh`, NO `position: fixed; inset: 0`, NO `43vh` center padding), preserve original `clip_props` text with zero `{{...}}` braces, move into a clean headroom/corner/lower-third safe zone clear of faces and captions, bump font-size >= {min_authored_font_px}px (so rendered CSS >= 14px), and ensure WCAG AA pill contrast."
            )
        };
        obj.insert("escalation_note".to_string(), json!(escalation_msg));
    }
    payload_obj
}

#[allow(clippy::too_many_arguments)]
async fn request_repaired_html(
    openrouter: &OpenRouterClient,
    model: &str,
    fallbacks: &[String],
    supports_reasoning: bool,
    project: &Project,
    brand: Option<&BrandPlaybook>,
    plan: &ClipRepairPlan,
    repair_round: usize,
    cancel: &CancellationToken,
) -> Result<String, String> {
    let has_video_clips = project
        .tracks
        .iter()
        .filter(|t| (t.id == "v1" || t.id == "v2") && !t.muted)
        .any(|t| t.clips.iter().any(|c| c.duration_sec > 0.0));
    let system_prompt = if !has_video_clips {
        PROGRAMMATIC_REPAIR_SYSTEM_PROMPT
    } else {
        FOOTAGE_OVERLAY_REPAIR_SYSTEM_PROMPT
    };
    let payload =
        build_repair_user_payload(project, brand, plan, repair_round, has_video_clips).to_string();

    let mut parts = vec![ContentPart::text(payload)];
    if let Some(ref frame) = plan.captured_frame {
        parts.push(ContentPart::ImageUrl {
            image_url: MediaUrlRef {
                url: format!("data:image/png;base64,{}", frame.png_base64),
            },
        });
    }

    let (req_model, req_models) = route_models(model, fallbacks);
    let req = ChatRequest {
        model: req_model,
        models: req_models,
        messages: vec![
            ChatMessage::system_cached(system_prompt),
            ChatMessage::user_parts(parts),
        ],
        session_id: Some(format!("solaris-qa-repair-{}-{}", project.id, plan.clip.id)),
        provider: Some(ProviderPreferences {
            allow_fallbacks: Some(true),
            ..ProviderPreferences::default()
        }),
        reasoning: supports_reasoning.then(|| ReasoningConfig {
            effort: Some("medium".to_string()),
            ..ReasoningConfig::default()
        }),
        max_tokens: Some(REPAIR_MAX_TOKENS),
        temperature: Some(0.15),
        ..ChatRequest::default()
    };

    let resp = openrouter
        .chat_stream(&req, Some(cancel), |_| {})
        .await
        .map_err(|err| super::vision::scrub_secrets(&err.to_string()))?;
    let text = resp
        .choices
        .first()
        .and_then(|c| c.message.content.as_ref())
        .map(|c| c.as_text())
        .unwrap_or_default();
    extract_repaired_html(&text)
        .ok_or_else(|| "repaired HTML could not be extracted from model response".to_string())
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn repair_gfx_clips_from_vision(
    backend: &dyn SolarisBackend,
    openrouter: &OpenRouterClient,
    vision_model: (&str, &[String]),
    supports_reasoning: bool,
    project: &Project,
    brand: Option<&BrandPlaybook>,
    clip_fixes: &[VisionClipFix],
    captured_by_clip: &HashMap<String, CapturedClipFrame>,
    repair_round: usize,
    cancel: &CancellationToken,
    ops_counter: Option<&AtomicU32>,
    already_repaired: &mut HashSet<String>,
    auto_fixes_applied: &mut u32,
    checks: &mut Vec<QaCheckItem>,
) -> Vec<String> {
    if cancel.is_cancelled() || !openrouter.is_configured() || clip_fixes.is_empty() {
        return Vec::new();
    }

    let plans = group_actionable_fixes(project, clip_fixes, captured_by_clip);
    if plans.is_empty() {
        return Vec::new();
    }

    let pulse_track = plans
        .iter()
        .find(|p| p.track_id == "g1")
        .map(|p| p.track_id.as_str())
        .unwrap_or_else(|| plans[0].track_id.as_str());
    let _ = backend
        .emit_cursor_pulse(
            &project.id,
            "inspector-01",
            AgentRole::Inspector,
            &format!("timeline.track.{pulse_track}"),
            &format!(
                "repairing {} GFX scene(s) (pass {repair_round})",
                plans.len()
            ),
        )
        .await;

    let (model, fallbacks) = vision_model;
    let repair_futures = plans.iter().map(|plan| {
        request_repaired_html(
            openrouter,
            model,
            fallbacks,
            supports_reasoning,
            project,
            brand,
            plan,
            repair_round,
            cancel,
        )
    });
    let repaired_results = join_all(repair_futures).await;

    let mut batch_commands = Vec::new();
    let mut ready_plans = Vec::new();

    for (plan, candidate_res) in plans.into_iter().zip(repaired_results) {
        if cancel.is_cancelled() {
            break;
        }
        let new_html = match candidate_res {
            Ok(html) => html,
            Err(err_msg) => {
                backend.emit_log(LogEntry {
                    id: uuid::Uuid::new_v4().to_string(),
                    timestamp: Utc::now(),
                    level: LogLevel::Warn,
                    source: "qa".to_string(),
                    project_id: Some(project.id.clone()),
                    run_id: None,
                    agent_id: Some("inspector-01".to_string()),
                    message: format!(
                        "Inspector QA repair failed for '{}' ({})",
                        plan.clip.label, plan.clip.id
                    ),
                    details: Some(err_msg),
                });
                continue;
            }
        };
        if new_html.trim() == plan.current_html.trim() {
            continue;
        }
        let lint = lint_gfx_html(&new_html);
        if !lint.valid || lint.descendant_svg_trap {
            let reason_details = if !lint.valid {
                lint.errors.join("; ")
            } else {
                lint.warnings
                    .iter()
                    .filter(|w| w.contains("Descendant CSS selector"))
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("; ")
            };
            backend.emit_log(LogEntry {
                id: uuid::Uuid::new_v4().to_string(),
                timestamp: Utc::now(),
                level: LogLevel::Warn,
                source: "qa".to_string(),
                project_id: Some(project.id.clone()),
                run_id: None,
                agent_id: Some("inspector-01".to_string()),
                message: format!(
                    "Skipped Inspector QA repair for '{}' ({}): repaired HTML failed lint",
                    plan.clip.label, plan.clip.id
                ),
                details: Some(reason_details),
            });
            continue;
        }

        let ClipKind::Gfx { mut gfx } = plan.clip.payload.clone() else {
            continue;
        };
        gfx.inline_html = Some(std::sync::Arc::new(new_html));

        batch_commands.push(TimelineCommand::DeleteClip {
            track_id: plan.track_id.clone(),
            clip_id: plan.clip.id.clone(),
        });
        batch_commands.push(TimelineCommand::PlaceGfx {
            track_id: plan.track_id.clone(),
            clip_id: plan.clip.id.clone(),
            label: plan.clip.label.clone(),
            start_sec: plan.clip.start_sec,
            duration_sec: plan.clip.duration_sec,
            gfx,
        });
        batch_commands.push(TimelineCommand::UpdateClipTransform {
            track_id: plan.track_id.clone(),
            clip_id: plan.clip.id.clone(),
            transform: plan.clip.transform.clone(),
        });
        crate::tools::push_restore_clip_metadata(
            &mut batch_commands,
            &plan.track_id,
            &plan.clip.id,
            &plan.clip,
        );
        ready_plans.push(plan);
    }

    if ready_plans.is_empty() || cancel.is_cancelled() {
        return Vec::new();
    }

    let summary = if ready_plans.len() == 1 {
        format!("QA repaired GFX '{}'", ready_plans[0].clip.label)
    } else {
        format!("QA repaired {} GFX scenes", ready_plans.len())
    };
    let batch = TimelineCommand::Batch {
        commands: batch_commands,
        summary: Some(summary),
    };

    let mut lock_tracks: Vec<&str> = Vec::new();
    for plan in &ready_plans {
        if !lock_tracks.contains(&plan.track_id.as_str()) {
            lock_tracks.push(plan.track_id.as_str());
        }
    }

    if !apply_locked_op_tracks(
        backend,
        &project.id,
        &lock_tracks,
        batch,
        "Vision QA visual auto-repair",
        ops_counter,
    )
    .await
    {
        return Vec::new();
    }

    let mut repaired_ids = Vec::with_capacity(ready_plans.len());
    for plan in ready_plans {
        if already_repaired.insert(plan.clip.id.clone()) {
            *auto_fixes_applied += 1;
        }
        repaired_ids.push(plan.clip.id.clone());
        let first_defect = plan
            .defects
            .first()
            .map(|d| d.defect.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or("visual layout defect");
        let pass_suffix = if repair_round > 1 {
            format!(" (pass {repair_round})")
        } else {
            String::new()
        };
        checks.push(QaCheckItem {
            id: format!("vision-repaired-r{repair_round}-{}", plan.clip.id),
            category: "visual".to_string(),
            severity: QaSeverity::Fixed,
            message: format!(
                "Auto-repaired GFX '{}' ({}){pass_suffix}: addressed '{}'.",
                plan.clip.label, plan.clip.id, first_defect
            ),
            time_sec: Some(plan.clip.start_sec),
            auto_fixed: true,
            ..Default::default()
        });
        backend.emit_log(LogEntry {
            id: uuid::Uuid::new_v4().to_string(),
            timestamp: Utc::now(),
            level: LogLevel::Info,
            source: "qa".to_string(),
            project_id: Some(project.id.clone()),
            run_id: None,
            agent_id: Some("inspector-01".to_string()),
            message: format!(
                "Inspector QA auto-repaired GFX '{}' ({}){pass_suffix}",
                plan.clip.label, plan.clip.id
            ),
            details: Some(first_defect.to_string()),
        });
    }

    repaired_ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use solaris_core_ir::{AspectPreset, AudioSettings, GfxInstance, Transform2D};

    #[test]
    fn extract_repaired_html_parses_json_fenced_html_and_raw_html() {
        let json_raw = r#"{"inline_html": "<div class=\"clip\" data-start=\"0\" data-duration=\"4\">Fixed</div>"}"#;
        assert_eq!(
            extract_repaired_html(json_raw).as_deref(),
            Some(r#"<div class="clip" data-start="0" data-duration="4">Fixed</div>"#)
        );

        let fenced =
            "```html\n<div class=\"clip\" data-start=\"0\" data-duration=\"4\">Hi</div>\n```";
        assert_eq!(
            extract_repaired_html(fenced).as_deref(),
            Some(r#"<div class="clip" data-start="0" data-duration="4">Hi</div>"#)
        );

        let prose_wrapped = "Here is the repaired HTML:\n<style>.x{color:#fff}</style><div class=\"clip\" data-start=\"0\" data-duration=\"4\">Clean</div>\nHope this helps!";
        assert_eq!(
            extract_repaired_html(prose_wrapped).as_deref(),
            Some(
                r#"<style>.x{color:#fff}</style><div class="clip" data-start="0" data-duration="4">Clean</div>"#
            )
        );

        assert!(extract_repaired_html("   ").is_none());
    }

    #[test]
    fn group_actionable_fixes_prioritizes_issues_and_ignores_unknown_clips() {
        let mut proj = Project::new_default("repair_group", AspectPreset::Vertical9x16);
        let g1 = std::sync::Arc::make_mut(proj.tracks.iter_mut().find(|t| t.id == "g1").unwrap());
        for (id, start) in [("s1", 0.0), ("s2", 4.0)] {
            g1.clips.push(Clip {
                id: id.into(),
                label: id.into(),
                start_sec: start,
                duration_sec: 4.0,
                source_in_sec: 0.0,
                transform: Transform2D::default(),
                audio: AudioSettings::default(),
                payload: ClipKind::Gfx {
                    gfx: GfxInstance {
                        asset_id: None,
                        props: json!({}),
                        inline_html: Some(
                            r#"<div class="clip" data-start="0" data-duration="4">Scene</div>"#
                                .to_string()
                                .into(),
                        ),
                        motion_assertions: Vec::new(),
                    },
                },
                transition_in: None,
                playback_rate: None,
                speed_ramp: None,
            });
        }
        let fixes = vec![
            VisionClipFix {
                clip_id: "unknown".into(),
                severity: "issue".into(),
                defect: "Ghost".into(),
                fix_instruction: "Ignore".into(),
                ..Default::default()
            },
            VisionClipFix {
                clip_id: "s1".into(),
                severity: "warning".into(),
                defect: "Progress bar".into(),
                fix_instruction: "Remove progress bar".into(),
                ..Default::default()
            },
            VisionClipFix {
                clip_id: "s2".into(),
                severity: "issue".into(),
                defect: "Clipped label".into(),
                fix_instruction: "Add padding".into(),
                ..Default::default()
            },
        ];
        let plans = group_actionable_fixes(&proj, &fixes, &HashMap::new());
        assert_eq!(plans.len(), 2);
        assert_eq!(
            plans[0].clip.id, "s2",
            "issue clip must be prioritized first"
        );
        assert_eq!(plans[1].clip.id, "s1");

        let remaining_issues = filter_remaining_issue_fixes(&fixes);
        assert_eq!(remaining_issues.len(), 2);
        assert!(remaining_issues.iter().all(|f| f.severity == "issue"));
        assert!(!remaining_issues.iter().any(|f| f.clip_id == "s1"));
    }

    #[test]
    fn group_actionable_fixes_collects_gfx_clips_across_g1_and_t2_respecting_locks() {
        let mut proj = Project::new_default("repair_t2", AspectPreset::Vertical9x16);
        let t2 = std::sync::Arc::make_mut(proj.tracks.iter_mut().find(|t| t.id == "t2").unwrap());
        t2.clips.push(Clip {
            id: "t2-title".into(),
            label: "Kinetic Title".into(),
            start_sec: 1.0,
            duration_sec: 3.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: None,
                    props: json!({}),
                    inline_html: Some(
                        r#"<div class="clip" data-start="0" data-duration="3">Title</div>"#
                            .to_string()
                            .into(),
                    ),
                    motion_assertions: Vec::new(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });

        let fixes = vec![VisionClipFix {
            clip_id: "t2-title".into(),
            severity: "issue".into(),
            defect: "Contrast too low".into(),
            fix_instruction: "Use --brand-ink".into(),
            ..Default::default()
        }];
        let plans = group_actionable_fixes(&proj, &fixes, &HashMap::new());
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].track_id, "t2");
        assert_eq!(plans[0].clip.id, "t2-title");

        // Locking T2 skips T2 repair cleanly
        std::sync::Arc::make_mut(proj.tracks.iter_mut().find(|t| t.id == "t2").unwrap()).locked =
            true;
        assert!(group_actionable_fixes(&proj, &fixes, &HashMap::new()).is_empty());
    }

    #[test]
    fn footage_repair_prompt_forbids_full_canvas_stretch_and_vertical_center_padding() {
        assert!(
            FOOTAGE_OVERLAY_REPAIR_SYSTEM_PROMPT.contains("background: transparent !important")
        );
        assert!(FOOTAGE_OVERLAY_REPAIR_SYSTEM_PROMPT.contains("width: 100vw"));
        assert!(FOOTAGE_OVERLAY_REPAIR_SYSTEM_PROMPT.contains("height: 100vh"));
        assert!(FOOTAGE_OVERLAY_REPAIR_SYSTEM_PROMPT.contains("position: fixed; inset: 0"));
        assert!(FOOTAGE_OVERLAY_REPAIR_SYSTEM_PROMPT.contains("43vh"));
        assert!(FOOTAGE_OVERLAY_REPAIR_SYSTEM_PROMPT.contains("STRICTLY FORBIDDEN"));
        assert!(FOOTAGE_OVERLAY_REPAIR_SYSTEM_PROMPT.contains("{{...}}"));

        assert!(
            PROGRAMMATIC_REPAIR_SYSTEM_PROMPT
                .contains("position:fixed;inset:0;width:100vw;height:100vh")
        );
        assert!(PROGRAMMATIC_REPAIR_SYSTEM_PROMPT.contains("3-zone CSS Grid"));
        assert!(!PROGRAMMATIC_REPAIR_SYSTEM_PROMPT.contains("13px"));
        assert!(PROGRAMMATIC_REPAIR_SYSTEM_PROMPT.contains(">= 14px"));
    }

    #[test]
    fn repair_user_payload_computes_min_authored_font_px_from_transform_scale() {
        assert_eq!(compute_min_authored_font_px(1.0), 14);
        assert_eq!(compute_min_authored_font_px(1.25), 14);
        assert_eq!(compute_min_authored_font_px(0.94), 15);
        assert_eq!(compute_min_authored_font_px(0.75), 19);
        assert_eq!(compute_min_authored_font_px(0.10), 56);

        let proj = Project::new_default("repair_scale", AspectPreset::Vertical9x16);
        let plan = ClipRepairPlan {
            track_id: "g1".into(),
            clip: Clip {
                id: "g1-pill".into(),
                label: "Pill".into(),
                start_sec: 0.0,
                duration_sec: 3.0,
                source_in_sec: 0.0,
                transform: Transform2D {
                    scale: 0.94,
                    ..Transform2D::default()
                },
                audio: AudioSettings::default(),
                payload: ClipKind::Gfx {
                    gfx: GfxInstance {
                        asset_id: None,
                        props: json!({}),
                        inline_html: Some(r#"<div class="clip">Hi</div>"#.to_string().into()),
                        motion_assertions: Vec::new(),
                    },
                },
                transition_in: None,
                playback_rate: None,
                speed_ramp: None,
            },
            current_html: r#"<div class="clip">Hi</div>"#.into(),
            defects: vec![VisionClipFix {
                clip_id: "g1-pill".into(),
                severity: "warning".into(),
                defect: "[text_below_floor] rendered 13.16px".into(),
                ..Default::default()
            }],
            captured_frame: None,
        };
        let payload = build_repair_user_payload(&proj, None, &plan, 1, true);
        assert_eq!(payload["transform_scale"], 0.94);
        assert_eq!(payload["min_authored_font_px"], 15);
    }

    #[test]
    fn qa_repair_restore_metadata_appends_non_default_commands() {
        use solaris_core_ir::{SpeedRampPreset, TransitionKind, TransitionSpec};

        let transition = TransitionSpec {
            kind: TransitionKind::Crossfade,
            duration_sec: 0.35,
        };
        let audio = AudioSettings {
            gain_db: -6.0,
            fade_out_sec: 0.2,
            ..AudioSettings::default()
        };
        let clip = Clip {
            id: "g1-card".into(),
            label: "Card".into(),
            start_sec: 1.0,
            duration_sec: 3.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: audio.clone(),
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: None,
                    props: json!({}),
                    inline_html: Some(r#"<div>Hi</div>"#.to_string().into()),
                    motion_assertions: Vec::new(),
                },
            },
            transition_in: Some(transition.clone()),
            playback_rate: Some(1.5),
            speed_ramp: Some(SpeedRampPreset::EaseIn),
        };

        let mut cmds = Vec::new();
        crate::tools::push_restore_clip_metadata(&mut cmds, "g1", &clip.id, &clip);
        assert_eq!(cmds.len(), 3);
        assert_eq!(
            cmds[0],
            TimelineCommand::SetClipTransition {
                track_id: "g1".to_string(),
                clip_id: "g1-card".to_string(),
                transition_in: Some(transition),
            }
        );
        assert_eq!(
            cmds[1],
            TimelineCommand::SetClipSpeed {
                track_id: "g1".to_string(),
                clip_id: "g1-card".to_string(),
                playback_rate: Some(1.5),
                speed_ramp: Some(SpeedRampPreset::EaseIn),
            }
        );
        assert_eq!(
            cmds[2],
            TimelineCommand::SetAudioSettings {
                track_id: "g1".to_string(),
                clip_id: "g1-card".to_string(),
                audio,
            }
        );

        // Default metadata emits no extra commands
        let default_clip = Clip {
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
            audio: AudioSettings::default(),
            ..clip
        };
        let mut default_cmds = Vec::new();
        crate::tools::push_restore_clip_metadata(
            &mut default_cmds,
            "g1",
            &default_clip.id,
            &default_clip,
        );
        assert!(default_cmds.is_empty());
    }
}
