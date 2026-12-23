use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use chrono::Utc;
use futures_util::future::join_all;
use serde_json::json;
use solaris_core_ir::{
    AgentRole, BrandPlaybook, ClipKind, LogEntry, LogLevel, MediaKind, Project, QaCheckItem,
    QaReport, QaSeverity, SavedCodeAsset, SwarmRunState,
};
use tokio_util::sync::CancellationToken;

use crate::backend::SolarisBackend;
use crate::error::AgentError;
use crate::openrouter::OpenRouterClient;

use super::llm::{emit_swarm_log, run_llm_worker_loop};
use super::media_prep::collect_document_excerpts;
use super::progress::{SwarmProgressTracker, lerp_progress};
use super::qa::{QaPassOptions, qa_meets_contract, run_qa_pass_with_options};
use super::refine::{refinement_agent_id, refinement_tracks};
use super::request::SwarmRunMode;
use super::{TrackLockGuard, is_programmatic_visuals};

pub const MAX_INSPECTOR_ROUNDS: usize = 4;

pub struct InspectorLoopOptions<'a> {
    pub backend: &'a Arc<dyn SolarisBackend>,
    pub openrouter: Option<&'a OpenRouterClient>,
    pub vision_model: Option<(&'a str, &'a [String])>,
    pub director_supports_reasoning: bool,
    pub worker_model: Option<(&'a str, &'a [String], bool)>,
    pub project_id: &'a str,
    pub run_id: Option<&'a str>,
    pub prompt: &'a str,
    pub brand: &'a BrandPlaybook,
    pub assets: &'a [SavedCodeAsset],
    pub specialist_errors: &'a [String],
    pub auto_fix: bool,
    pub cancel: &'a CancellationToken,
    pub ops_counter: Option<&'a AtomicU32>,
    pub progress_range: (f32, f32),
}

fn count_severities(report: &QaReport) -> (usize, usize) {
    let mut issues = 0usize;
    let mut warnings = 0usize;
    for chk in &report.checks {
        match chk.severity {
            QaSeverity::Issue => issues += 1,
            QaSeverity::Warning => warnings += 1,
            QaSeverity::Pass | QaSeverity::Fixed => {}
        }
    }
    (issues, warnings)
}

fn is_regression(candidate: &QaReport, best: &QaReport) -> bool {
    let (cand_issues, cand_warns) = count_severities(candidate);
    let (best_issues, best_warns) = count_severities(best);
    cand_issues > best_issues
        || (cand_issues == best_issues && candidate.score < best.score)
        || (cand_issues == best_issues && candidate.score == best.score && cand_warns > best_warns)
}

fn count_net_undo_ops(project: &Project, since_rev: u64) -> usize {
    let net = project
        .activity_log
        .iter()
        .filter(|e| e.revision > since_rev)
        .fold(0isize, |acc, e| {
            if e.command_kind == "undo" {
                acc - 1
            } else if e.command_kind != "update_media_intelligence" {
                acc + 1
            } else {
                acc
            }
        });
    (net.max(0) as usize).min(100)
}

fn is_improvement(candidate: &QaReport, best: &QaReport) -> bool {
    let (cand_issues, cand_warns) = count_severities(candidate);
    let (best_issues, best_warns) = count_severities(best);
    cand_issues < best_issues
        || (cand_issues == best_issues && candidate.score > best.score)
        || (cand_issues == best_issues && candidate.score == best.score && cand_warns < best_warns)
}

fn emit_inspector_log(
    backend: &dyn SolarisBackend,
    project_id: &str,
    run_id: Option<&str>,
    level: LogLevel,
    message: impl Into<String>,
    details: Option<String>,
) {
    if let Some(rid) = run_id {
        emit_swarm_log(
            backend,
            level,
            "qa",
            project_id,
            rid,
            Some("inspector-01"),
            message,
            details,
        );
    } else {
        backend.emit_log(LogEntry {
            id: uuid::Uuid::new_v4().to_string(),
            timestamp: Utc::now(),
            level,
            source: "qa".to_string(),
            project_id: Some(project_id.to_string()),
            run_id: None,
            agent_id: Some("inspector-01".to_string()),
            message: message.into(),
            details,
        });
    }
}

fn role_for_clip_track(project: &Project, clip_id: &str) -> Option<AgentRole> {
    let track_id = project
        .tracks
        .iter()
        .find(|t| t.clips.iter().any(|c| c.id == clip_id))
        .map(|t| t.id.as_str())?;
    match track_id {
        "t1" => Some(AgentRole::Caps),
        "t2" | "g1" => Some(AgentRole::Gfx),
        "v2" => Some(AgentRole::BRoll),
        "v1" | "a1" => Some(AgentRole::Razor),
        "fx" => Some(AgentRole::Grade),
        "a2" => Some(AgentRole::Mix),
        _ => None,
    }
}

fn contains_any_keyword(haystack: &str, needles: &[&str]) -> bool {
    let lower = haystack.to_ascii_lowercase();
    needles.iter().any(|n| lower.contains(n))
}

fn combined_check_text(chk: &QaCheckItem) -> String {
    match chk.fix_hint.as_deref() {
        Some(hint) => format!("{} {hint}", chk.message),
        None => chk.message.clone(),
    }
}

fn map_check_to_role(project: &Project, chk: &QaCheckItem) -> Option<AgentRole> {
    if !matches!(chk.severity, QaSeverity::Issue | QaSeverity::Warning) {
        return None;
    }
    if chk.id.starts_with("specialist-error-") || chk.id == "qa-cancelled" {
        return None;
    }
    let has_visual_media = project
        .media_pool
        .iter()
        .any(|m| matches!(m.kind, MediaKind::Video | MediaKind::Image));
    let has_v_clips = project
        .tracks
        .iter()
        .filter(|t| (t.id == "v1" || t.id == "v2") && !t.muted)
        .any(|t| !t.clips.is_empty());
    let has_gfx_clips = project
        .tracks
        .iter()
        .filter(|t| (t.id == "g1" || t.id == "t2") && !t.muted)
        .flat_map(|t| t.clips.iter())
        .any(|c| matches!(c.payload, ClipKind::Gfx { .. }));

    if let Some(code) = chk.code.as_deref() {
        match code {
            "vision_role_caps" => return Some(AgentRole::Caps),
            "vision_role_grade" => return has_v_clips.then_some(AgentRole::Grade),
            "vision_role_b_roll" => return has_v_clips.then_some(AgentRole::BRoll),
            "vision_role_razor" => return has_v_clips.then_some(AgentRole::Razor),
            "vision_role_gfx" => return Some(AgentRole::Gfx),
            _ => {}
        }
    }

    match chk.category.as_str() {
        "audio" => Some(AgentRole::Mix),
        "captions" => Some(AgentRole::Caps),
        "color" => has_v_clips.then_some(AgentRole::Grade),
        "safe_zone" => {
            if let Some(cid) = chk.clip_id.as_deref()
                && let Some(role) = role_for_clip_track(project, cid)
            {
                return Some(role);
            }
            if chk.id.starts_with("safezone-gfx-") || chk.id.starts_with("overlap-") {
                Some(AgentRole::Gfx)
            } else {
                Some(AgentRole::Caps)
            }
        }
        "gfx" => Some(AgentRole::Gfx),
        "timeline" => {
            if let Some(cid) = chk.clip_id.as_deref()
                && let Some(role) = role_for_clip_track(project, cid)
            {
                return Some(role);
            }
            if chk.id.starts_with("g1-") || (!has_visual_media && !has_v_clips) {
                Some(AgentRole::Gfx)
            } else if chk.id.starts_with("v2-")
                || (has_v_clips
                    && contains_any_keyword(
                        &combined_check_text(chk),
                        &["b-roll", "broll", "cutaway"],
                    ))
            {
                Some(AgentRole::BRoll)
            } else {
                Some(AgentRole::Razor)
            }
        }
        "visual" => {
            if let Some(cid) = chk.clip_id.as_deref()
                && let Some(role) = role_for_clip_track(project, cid)
            {
                return Some(role);
            }
            let text = combined_check_text(chk);
            if contains_any_keyword(
                &text,
                &["subtitle", "caption", "burned-in", "burned in", "legenda"],
            ) {
                return Some(AgentRole::Caps);
            }
            if has_v_clips
                && contains_any_keyword(
                    &text,
                    &[
                        "color",
                        "grade",
                        "contrast",
                        "exposure",
                        "lut",
                        "saturation",
                        "skin tone",
                        "washed out",
                        "log footage",
                    ],
                )
            {
                return Some(AgentRole::Grade);
            }
            if has_v_clips && contains_any_keyword(&text, &["b-roll", "broll", "cutaway"]) {
                return Some(AgentRole::BRoll);
            }
            if has_v_clips
                && contains_any_keyword(
                    &text,
                    &[
                        "framing",
                        "silence",
                        "jump cut",
                        "a-roll",
                        "aroll",
                        "black gap",
                        "dead gap",
                        "razor",
                    ],
                )
            {
                return Some(AgentRole::Razor);
            }
            if has_gfx_clips {
                Some(AgentRole::Gfx)
            } else if has_v_clips {
                Some(AgentRole::Grade)
            } else {
                None
            }
        }
        _ => None,
    }
}

pub(crate) fn build_inspector_fix_targets(
    project: &Project,
    report: &QaReport,
) -> Vec<(AgentRole, Vec<&'static str>, String)> {
    let mut notes_by_role: BTreeMap<u8, (AgentRole, Vec<String>)> = BTreeMap::new();
    let role_order = |r: AgentRole| -> u8 {
        match r {
            AgentRole::Razor => 0,
            AgentRole::BRoll => 1,
            AgentRole::Grade => 2,
            AgentRole::Caps => 3,
            AgentRole::Gfx => 4,
            AgentRole::Mix => 5,
            _ => 9,
        }
    };

    for chk in &report.checks {
        let Some(role) = map_check_to_role(project, chk) else {
            continue;
        };
        let tag = if chk.severity == QaSeverity::Issue {
            "ISSUE"
        } else {
            "WARN"
        };
        let mut line = format!("[{tag}] {}: {}", chk.id, chk.message);
        if let Some(cid) = chk.clip_id.as_deref() {
            line.push_str(&format!(" (clip_id={cid})"));
        }
        if let Some(sel) = chk.selector.as_deref() {
            line.push_str(&format!(" (selector={sel})"));
        }
        if let Some(hint) = chk.fix_hint.as_deref() {
            line.push_str(&format!(" [Fix: {hint}]"));
        }
        if let Some(col) = chk.suggested_color.as_deref() {
            line.push_str(&format!(" [suggested_color={col}]"));
        }
        notes_by_role
            .entry(role_order(role))
            .or_insert_with(|| (role, Vec::new()))
            .1
            .push(line);
    }

    let mut targets = Vec::new();
    for (_, (role, lines)) in notes_by_role {
        let tracks: Vec<&'static str> = refinement_tracks(role)
            .iter()
            .copied()
            .filter(|tid| !project.tracks.iter().any(|t| t.id == *tid && t.locked))
            .collect();
        if tracks.is_empty() {
            continue;
        }
        let mut dedup = HashSet::new();
        let unique_lines: Vec<String> = lines
            .into_iter()
            .filter(|l| dedup.insert(l.clone()))
            .take(8)
            .collect();
        let instruction = format!(
            "Inspector QA scored {}/100 (contract requires >= 80/100 with 0 issues). Fix ONLY the reported defects on your tracks ({}) without breaking passing scenes:\n- {}",
            report.score,
            tracks.join(", "),
            unique_lines.join("\n- ")
        );
        targets.push((role, tracks, instruction));
    }
    targets
}

/// Runs Solaris Inspector (`inspector-01`) as an active swarm gatekeeper until
/// `score >= 80 && issue_count == 0` or the bounded safety cap (`MAX_INSPECTOR_ROUNDS = 4`)
/// / regression guard / plateau breaker stops cleanly.
pub async fn run_inspector_qa_loop(opts: InspectorLoopOptions<'_>) -> QaReport {
    run_inspector_qa_loop_tracked(opts, None, None).await
}

pub(crate) async fn run_inspector_qa_loop_tracked(
    opts: InspectorLoopOptions<'_>,
    tracker: Option<&Arc<SwarmProgressTracker>>,
    prefetched_documents: Option<Arc<[serde_json::Value]>>,
) -> QaReport {
    let (p_start, p_end) = opts.progress_range;
    let map_progress = |frac: f32| p_start + (p_end - p_start) * frac.clamp(0.0, 1.0);

    let report_to_tracker =
        |report: &QaReport, active_roles: Vec<AgentRole>, label: String, frac: f32| {
            if let Some(tracker) = tracker {
                let r = report.clone();
                tracker.update(move |s| {
                    s.state = SwarmRunState::RunningQa;
                    s.progress = s.progress.max(map_progress(frac));
                    s.phase_label = label;
                    s.active_roles = active_roles;
                    s.qa_report = Some(r);
                });
            }
        };

    let progress_cb = |frac: f32, label: String| {
        if let Some(tracker) = tracker {
            tracker.advance(map_progress(frac * 0.55), Some(label));
        }
    };
    let round_cb = |interim: &QaReport, round_idx: usize| {
        let (issues, warns) = count_severities(interim);
        let label = if round_idx == 0 {
            format!(
                "Inspector baseline QA {}/100 ({issues} issue(s), {warns} warn)",
                interim.score
            )
        } else {
            format!(
                "Inspector QA {}/100 after visual pass {round_idx} ({issues} issue(s), {warns} warn)",
                interim.score
            )
        };
        report_to_tracker(
            interim,
            vec![AgentRole::Inspector],
            label,
            (0.15 + 0.12 * (round_idx as f32)).min(0.55),
        );
    };

    let mut best_report = run_qa_pass_with_options(
        opts.backend.as_ref(),
        opts.openrouter,
        opts.vision_model,
        opts.project_id,
        opts.auto_fix,
        opts.cancel,
        opts.ops_counter,
        QaPassOptions {
            specialist_errors: opts.specialist_errors,
            director_supports_reasoning: opts.director_supports_reasoning,
            on_progress: tracker.map(|_| &progress_cb as &(dyn Fn(f32, String) + Send + Sync)),
            on_round_report: tracker
                .map(|_| &round_cb as &(dyn Fn(&QaReport, usize) + Send + Sync)),
        },
    )
    .await;

    let (init_issues, init_warns) = count_severities(&best_report);
    let init_passed = qa_meets_contract(&best_report);
    emit_inspector_log(
        opts.backend.as_ref(),
        opts.project_id,
        opts.run_id,
        if init_passed {
            LogLevel::Info
        } else {
            LogLevel::Warn
        },
        format!(
            "Inspector Round 1 QA: {}/100 ({} · {init_issues} issue(s), {init_warns} warn)",
            best_report.score,
            if init_passed {
                "passed"
            } else {
                "below 80+ gate"
            }
        ),
        best_report.multimodal_summary.clone(),
    );

    if let Some(tracker) = tracker {
        let r = best_report.clone();
        tracker.update(|s| {
            s.qa_report = Some(r);
        });
    }

    if !opts.auto_fix || opts.cancel.is_cancelled() || qa_meets_contract(&best_report) {
        return best_report;
    }

    let Some(openrouter) = opts.openrouter.filter(|c| c.is_configured()) else {
        return best_report;
    };
    let resolved_worker = opts.worker_model.or_else(|| {
        opts.vision_model
            .map(|(m, fb)| (m, fb, opts.director_supports_reasoning))
    });
    let Some((worker_model, worker_fallbacks, worker_reasoning)) = resolved_worker else {
        return best_report;
    };

    let mut cached_documents = prefetched_documents;

    for round in 2..=MAX_INSPECTOR_ROUNDS {
        if opts.cancel.is_cancelled() || qa_meets_contract(&best_report) {
            break;
        }
        let Ok(project) = opts.backend.get_project(opts.project_id).await else {
            break;
        };
        let pre_round_rev = project.revision;
        let targets = build_inspector_fix_targets(&project, &best_report);
        if targets.is_empty() {
            break;
        }
        if cached_documents.is_none() {
            match collect_document_excerpts(opts.backend.as_ref(), &project, opts.cancel).await {
                Ok(docs) => cached_documents = Some(Arc::from(docs)),
                Err(AgentError::Cancelled) => break,
                Err(_) => cached_documents = Some(Arc::from(Vec::new())),
            }
        }
        let round_docs = cached_documents.clone();

        let mut active_roles = vec![AgentRole::Inspector];
        let mut role_labels = Vec::new();
        for (role, _, _) in &targets {
            active_roles.push(*role);
            role_labels.push(refinement_agent_id(*role));
        }
        let phase = format!(
            "Inspector QA {}/100 -> dispatching {} (round {round}/{MAX_INSPECTOR_ROUNDS})",
            best_report.score,
            role_labels.join(", ")
        );
        let frac = lerp_progress(0.55, 0.92, round - 1, MAX_INSPECTOR_ROUNDS);
        report_to_tracker(&best_report, active_roles, phase.clone(), frac);

        let _ = opts
            .backend
            .emit_cursor_pulse(
                opts.project_id,
                "inspector-01",
                AgentRole::Inspector,
                "program.stage",
                &format!("QA {}/100 · round {round}", best_report.score),
            )
            .await;

        let round_ops = Arc::new(AtomicU32::new(0));
        let dispatch_futures = targets.iter().map(|(role, tracks, instruction)| {
            let backend = opts.backend.clone();
            let round_ops = round_ops.clone();
            let project_snap = project.clone();
            let tracks_vec: Vec<&'static str> = tracks.clone();
            let instr = instruction.clone();
            let rid = opts.run_id.unwrap_or("qa-inspector").to_string();
            let docs = round_docs.clone();
            async move {
                let agent_id = refinement_agent_id(*role);
                let anchor = tracks_vec
                    .first()
                    .map_or_else(|| "timeline".to_string(), |t| format!("timeline.track.{t}"));
                let _ = backend
                    .emit_cursor_pulse(
                        &project_snap.id,
                        agent_id,
                        *role,
                        &anchor,
                        "fixing QA defect",
                    )
                    .await;
                let Ok(lock) = TrackLockGuard::acquire(
                    backend.clone(),
                    &project_snap.id,
                    &tracks_vec,
                    agent_id,
                    *role,
                )
                .await
                else {
                    return Ok::<u32, AgentError>(0);
                };
                let full_instruction = format!(
                    "User video goal: \"{}\". {instr}\nCurrent project tracks summary: {}",
                    opts.prompt,
                    json!(
                        project_snap
                            .tracks
                            .iter()
                            .filter(|t| tracks_vec.contains(&t.id.as_str()))
                            .map(|t| json!({
                                "id": t.id,
                                "clips": t.clips.iter().map(|c| json!({
                                    "id": c.id,
                                    "label": c.label,
                                    "start_sec": c.start_sec,
                                    "duration_sec": c.duration_sec,
                                    "transform": c.transform,
                                    "audio": c.audio,
                                })).collect::<Vec<_>>()
                            }))
                            .collect::<Vec<_>>()
                    )
                );
                let programmatic_visuals = is_programmatic_visuals(&project_snap);
                let res = run_llm_worker_loop(
                    &backend,
                    openrouter,
                    worker_model,
                    worker_fallbacks,
                    worker_reasoning,
                    &rid,
                    programmatic_visuals,
                    project_snap.duration_sec(),
                    &project_snap,
                    opts.brand,
                    opts.assets,
                    None,
                    agent_id,
                    *role,
                    &tracks_vec,
                    &full_instruction,
                    4,
                    SwarmRunMode::Refine,
                    docs.as_deref(),
                    opts.cancel,
                    &round_ops,
                )
                .await;
                lock.release().await;
                res
            }
        });
        let _ = join_all(dispatch_futures).await;
        if opts.cancel.is_cancelled() {
            break;
        }

        let worker_ops_committed = round_ops.load(Ordering::Relaxed);
        if worker_ops_committed == 0 {
            break;
        }
        if let Some(counter) = opts.ops_counter {
            counter.fetch_add(worker_ops_committed, Ordering::Relaxed);
        }

        let qa_round_ops = AtomicU32::new(0);
        let verify_frac = lerp_progress(0.65, 0.98, round - 1, MAX_INSPECTOR_ROUNDS);
        report_to_tracker(
            &best_report,
            vec![AgentRole::Inspector],
            format!("Inspector verifying fixes (round {round}/{MAX_INSPECTOR_ROUNDS})"),
            verify_frac,
        );
        let next_report = run_qa_pass_with_options(
            opts.backend.as_ref(),
            opts.openrouter,
            opts.vision_model,
            opts.project_id,
            true,
            opts.cancel,
            Some(&qa_round_ops),
            QaPassOptions {
                specialist_errors: opts.specialist_errors,
                director_supports_reasoning: opts.director_supports_reasoning,
                on_progress: None,
                on_round_report: None,
            },
        )
        .await;
        let total_round_ops = worker_ops_committed + qa_round_ops.load(Ordering::Relaxed);

        if is_regression(&next_report, &best_report) {
            let undo_steps = match opts.backend.get_project(opts.project_id).await {
                Ok(after_proj) => count_net_undo_ops(&after_proj, pre_round_rev)
                    .max(usize::from(total_round_ops > 0)),
                Err(_) => total_round_ops as usize,
            };
            for _ in 0..undo_steps {
                let _ = opts.backend.undo(opts.project_id).await;
            }
            emit_inspector_log(
                opts.backend.as_ref(),
                opts.project_id,
                opts.run_id,
                LogLevel::Warn,
                format!(
                    "Inspector rolled back regressive round {round} ({}/100 -> {}/100)",
                    best_report.score, next_report.score
                ),
                None,
            );
            break;
        }

        if let Some(counter) = opts.ops_counter {
            let qa_ops = qa_round_ops.load(Ordering::Relaxed);
            if qa_ops > 0 {
                counter.fetch_add(qa_ops, Ordering::Relaxed);
            }
        }

        let improved = is_improvement(&next_report, &best_report);
        let (next_issues, next_warns) = count_severities(&next_report);
        let next_passed = qa_meets_contract(&next_report);
        emit_inspector_log(
            opts.backend.as_ref(),
            opts.project_id,
            opts.run_id,
            if next_passed {
                LogLevel::Info
            } else {
                LogLevel::Warn
            },
            format!(
                "Inspector Round {round} QA: {}/100 ({} · {next_issues} issue(s), {next_warns} warn)",
                next_report.score,
                if next_passed {
                    "passed"
                } else {
                    "below 80+ gate"
                }
            ),
            next_report.multimodal_summary.clone(),
        );

        best_report = next_report;
        report_to_tracker(
            &best_report,
            vec![AgentRole::Inspector],
            format!("Inspector verified QA {}/100", best_report.score),
            verify_frac,
        );

        if !improved {
            break;
        }
    }

    best_report
}

#[cfg(test)]
mod tests {
    use super::*;
    use solaris_core_ir::{AspectPreset, AudioSettings, Clip, ClipKind, GfxInstance, Transform2D};

    #[test]
    fn maps_remaining_qa_checks_to_owning_specialists_and_respects_locked_tracks() {
        let mut proj = Project::new_default("inspector_map", AspectPreset::Vertical9x16);
        std::sync::Arc::make_mut(proj.tracks.iter_mut().find(|t| t.id == "g1").unwrap())
            .clips
            .push(Clip {
                id: "g-1".into(),
                label: "Scene 1".into(),
                start_sec: 0.0,
                duration_sec: 4.0,
                source_in_sec: 0.0,
                transform: Transform2D::default(),
                audio: AudioSettings::default(),
                payload: ClipKind::Gfx {
                    gfx: GfxInstance {
                        asset_id: None,
                        props: json!({}),
                        inline_html: Some("<div/>".to_string().into()),
                        motion_assertions: Vec::new(),
                    },
                },
                transition_in: None,
                playback_rate: None,
                speed_ramp: None,
            });
        // Lock t1 so Caps is skipped while Gfx and Mix remain targetable
        std::sync::Arc::make_mut(proj.tracks.iter_mut().find(|t| t.id == "t1").unwrap()).locked =
            true;

        let report = QaReport {
            passed: false,
            score: 60,
            frames_inspected: 2,
            auto_fixes_applied: 0,
            checks: vec![
                QaCheckItem {
                    id: "dom-audit-g-1-outside_safe_zone-0".into(),
                    category: "gfx".into(),
                    severity: QaSeverity::Warning,
                    message: "Element crosses right edge".into(),
                    clip_id: Some("g-1".into()),
                    selector: Some("#phone".into()),
                    fix_hint: Some("Move inside 5vw..95vw".into()),
                    ..Default::default()
                },
                QaCheckItem {
                    id: "cap-density-c1".into(),
                    category: "safe_zone".into(),
                    severity: QaSeverity::Warning,
                    message: "Caption too long".into(),
                    ..Default::default()
                },
                QaCheckItem {
                    id: "ducking-a2".into(),
                    category: "audio".into(),
                    severity: QaSeverity::Warning,
                    message: "Ducking missing".into(),
                    ..Default::default()
                },
            ],
            multimodal_summary: None,
            checked_at: Utc::now(),
        };

        let targets = build_inspector_fix_targets(&proj, &report);
        let roles: Vec<AgentRole> = targets.iter().map(|t| t.0).collect();
        assert_eq!(roles, vec![AgentRole::Gfx, AgentRole::Mix]);
        assert!(targets[0].2.contains("#phone"));
        assert!(targets[0].2.contains(">= 80/100"));
    }

    #[test]
    fn regression_detector_flags_dropped_score_or_new_issues() {
        let base = QaReport {
            passed: false,
            score: 75,
            frames_inspected: 3,
            auto_fixes_applied: 1,
            checks: vec![QaCheckItem {
                id: "w1".into(),
                category: "gfx".into(),
                severity: QaSeverity::Warning,
                message: "warn".into(),
                ..Default::default()
            }],
            multimodal_summary: None,
            checked_at: Utc::now(),
        };
        let worse_score = QaReport {
            score: 70,
            ..base.clone()
        };
        assert!(is_regression(&worse_score, &base));

        let new_issue = QaReport {
            score: 65,
            checks: vec![QaCheckItem {
                id: "i1".into(),
                category: "gfx".into(),
                severity: QaSeverity::Issue,
                message: "issue".into(),
                ..Default::default()
            }],
            ..base.clone()
        };
        assert!(is_regression(&new_issue, &base));

        let cleared = QaReport {
            passed: true,
            score: 95,
            checks: vec![],
            ..base.clone()
        };
        assert!(!is_regression(&cleared, &base));
        assert!(is_improvement(&cleared, &base));
    }

    #[test]
    fn net_undo_counter_subtracts_internal_rollbacks_and_ignores_media_intelligence() {
        use solaris_core_ir::OpLogEntry;

        let mut proj = Project::new_default("undo_count", AspectPreset::Vertical9x16);
        proj.activity_log = vec![
            OpLogEntry {
                revision: 4,
                timestamp: Utc::now(),
                agent_id: "director-01".into(),
                role: AgentRole::Director,
                command_kind: "place_gfx".into(),
                summary: "prior op".into(),
                ui_anchor: "timeline.track.g1".into(),
            },
            OpLogEntry {
                revision: 5,
                timestamp: Utc::now(),
                agent_id: "caps-01".into(),
                role: AgentRole::Caps,
                command_kind: "place_clip".into(),
                summary: "cap 1".into(),
                ui_anchor: "timeline.track.t1".into(),
            },
            OpLogEntry {
                revision: 6,
                timestamp: Utc::now(),
                agent_id: "caps-01".into(),
                role: AgentRole::Caps,
                command_kind: "place_clip".into(),
                summary: "cap 2".into(),
                ui_anchor: "timeline.track.t1".into(),
            },
            OpLogEntry {
                revision: 7,
                timestamp: Utc::now(),
                agent_id: "inspector-01".into(),
                role: AgentRole::Inspector,
                command_kind: "batch".into(),
                summary: "repair".into(),
                ui_anchor: "timeline.track.g1".into(),
            },
            OpLogEntry {
                revision: 8,
                timestamp: Utc::now(),
                agent_id: "user".into(),
                role: AgentRole::User,
                command_kind: "undo".into(),
                summary: "undo: repair".into(),
                ui_anchor: "timeline".into(),
            },
            OpLogEntry {
                revision: 9,
                timestamp: Utc::now(),
                agent_id: "director-01".into(),
                role: AgentRole::Director,
                command_kind: "update_media_intelligence".into(),
                summary: "analyzed".into(),
                ui_anchor: "media.pool".into(),
            },
        ];

        assert_eq!(count_net_undo_ops(&proj, 4), 2);
    }

    #[test]
    fn map_check_to_role_routes_visual_and_safe_zone_checks_by_track_and_keywords() {
        use solaris_core_ir::{CaptionBlock, CaptionPreset, ColorGrade};

        let mut proj = Project::new_default("routing_test", AspectPreset::Vertical9x16);
        std::sync::Arc::make_mut(proj.tracks.iter_mut().find(|t| t.id == "v1").unwrap())
            .clips
            .push(Clip {
                id: "v1-main".into(),
                label: "Main".into(),
                start_sec: 0.0,
                duration_sec: 8.0,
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
            });
        std::sync::Arc::make_mut(proj.tracks.iter_mut().find(|t| t.id == "t1").unwrap())
            .clips
            .push(Clip {
                id: "cap-t1".into(),
                label: "Cap".into(),
                start_sec: 0.0,
                duration_sec: 2.0,
                source_in_sec: 0.0,
                transform: Transform2D::default(),
                audio: AudioSettings::default(),
                payload: ClipKind::Caption {
                    caption: CaptionBlock {
                        words: std::sync::Arc::new(vec![]),
                        preset: CaptionPreset::Minimal,
                        font_family: "Sora".into(),
                        highlight_color: "#F7B733".into(),
                    },
                },
                transition_in: None,
                playback_rate: None,
                speed_ramp: None,
            });
        std::sync::Arc::make_mut(proj.tracks.iter_mut().find(|t| t.id == "fx").unwrap())
            .clips
            .push(Clip {
                id: "fx-1".into(),
                label: "Grade".into(),
                start_sec: 0.0,
                duration_sec: 8.0,
                source_in_sec: 0.0,
                transform: Transform2D::default(),
                audio: AudioSettings::default(),
                payload: ClipKind::Grade {
                    grade: ColorGrade::default(),
                },
                transition_in: None,
                playback_rate: None,
                speed_ramp: None,
            });

        // 1. Without G1/T2 GFX clips, a generic visual check on footage must NOT default to Gfx
        let generic_visual = QaCheckItem {
            id: "vision-warn-0".into(),
            category: "visual".into(),
            severity: QaSeverity::Warning,
            message: "Needs slight polish".into(),
            ..Default::default()
        };
        assert_eq!(
            map_check_to_role(&proj, &generic_visual),
            Some(AgentRole::Grade)
        );

        // 2. Now add G1 & T2 GFX clips and verify exact track + keyword routing
        for (tid, cid) in [("g1", "gfx-g1"), ("t2", "title-t2")] {
            std::sync::Arc::make_mut(proj.tracks.iter_mut().find(|t| t.id == tid).unwrap())
                .clips
                .push(Clip {
                    id: cid.into(),
                    label: cid.into(),
                    start_sec: 0.0,
                    duration_sec: 2.0,
                    source_in_sec: 0.0,
                    transform: Transform2D::default(),
                    audio: AudioSettings::default(),
                    payload: ClipKind::Gfx {
                        gfx: GfxInstance {
                            asset_id: None,
                            props: json!({}),
                            inline_html: Some("<div/>".to_string().into()),
                            motion_assertions: Vec::new(),
                        },
                    },
                    transition_in: None,
                    playback_rate: None,
                    speed_ramp: None,
                });
        }

        // T1 clip_id on "visual" routes to Caps (not Gfx)
        let t1_visual = QaCheckItem {
            id: "vision-issue-0".into(),
            category: "visual".into(),
            severity: QaSeverity::Issue,
            message: "Overlaps bottom band".into(),
            clip_id: Some("cap-t1".into()),
            ..Default::default()
        };
        assert_eq!(map_check_to_role(&proj, &t1_visual), Some(AgentRole::Caps));

        // G1 and T2 clip_ids on "visual" and "safe_zone" route to Gfx
        for cid in ["gfx-g1", "title-t2"] {
            let chk = QaCheckItem {
                id: "vision-issue-1".into(),
                category: "visual".into(),
                severity: QaSeverity::Issue,
                message: "Clip defect".into(),
                clip_id: Some(cid.into()),
                ..Default::default()
            };
            assert_eq!(map_check_to_role(&proj, &chk), Some(AgentRole::Gfx));
        }

        // FX and V1 clip_ids route to Grade and Razor
        assert_eq!(
            map_check_to_role(
                &proj,
                &QaCheckItem {
                    id: "v-fx".into(),
                    category: "visual".into(),
                    severity: QaSeverity::Warning,
                    message: "Color shift".into(),
                    clip_id: Some("fx-1".into()),
                    ..Default::default()
                }
            ),
            Some(AgentRole::Grade)
        );
        assert_eq!(
            map_check_to_role(
                &proj,
                &QaCheckItem {
                    id: "v-v1".into(),
                    category: "visual".into(),
                    severity: QaSeverity::Warning,
                    message: "Black frame".into(),
                    clip_id: Some("v1-main".into()),
                    ..Default::default()
                }
            ),
            Some(AgentRole::Razor)
        );

        // "captions" category routes to Caps
        assert_eq!(
            map_check_to_role(
                &proj,
                &QaCheckItem {
                    id: "vision-issue-caps".into(),
                    category: "captions".into(),
                    severity: QaSeverity::Issue,
                    message: "Captions collide".into(),
                    ..Default::default()
                }
            ),
            Some(AgentRole::Caps)
        );

        // Keyword routing when clip_id is None
        assert_eq!(
            map_check_to_role(
                &proj,
                &QaCheckItem {
                    id: "kw-cap".into(),
                    category: "visual".into(),
                    severity: QaSeverity::Issue,
                    message: "T1 pills stack right over burned-in subtitles".into(),
                    ..Default::default()
                }
            ),
            Some(AgentRole::Caps)
        );
        assert_eq!(
            map_check_to_role(
                &proj,
                &QaCheckItem {
                    id: "kw-grade".into(),
                    category: "visual".into(),
                    severity: QaSeverity::Warning,
                    message: "Exposure and LUT look washed out".into(),
                    ..Default::default()
                }
            ),
            Some(AgentRole::Grade)
        );
        assert_eq!(
            map_check_to_role(
                &proj,
                &QaCheckItem {
                    id: "kw-broll".into(),
                    category: "visual".into(),
                    severity: QaSeverity::Warning,
                    message: "B-roll cutaway jumps abruptly".into(),
                    ..Default::default()
                }
            ),
            Some(AgentRole::BRoll)
        );
        assert_eq!(
            map_check_to_role(
                &proj,
                &QaCheckItem {
                    id: "kw-razor".into(),
                    category: "visual".into(),
                    severity: QaSeverity::Issue,
                    message: "Dead gap and framing jump cut on A-roll".into(),
                    ..Default::default()
                }
            ),
            Some(AgentRole::Razor)
        );
    }

    #[test]
    fn programmatic_visuals_flag_reflects_visual_media_in_pool() {
        use solaris_core_ir::{AspectPreset, MediaAsset, MediaIntelligenceManifest};

        let mut proj = Project::new_default("prog_test", AspectPreset::Vertical9x16);
        assert!(
            is_programmatic_visuals(&proj),
            "empty media pool should be programmatic visuals"
        );

        proj.media_pool.push(MediaAsset {
            id: "a1".to_string(),
            name: "vo.wav".to_string(),
            path: "/tmp/vo.wav".to_string(),
            kind: MediaKind::Audio,
            role_hint: "voiceover".to_string(),
            added_at: proj.created_at,
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        });
        proj.media_pool.push(MediaAsset {
            id: "d1".to_string(),
            name: "brief.md".to_string(),
            path: "/tmp/brief.md".to_string(),
            kind: MediaKind::Document,
            role_hint: "reference".to_string(),
            added_at: proj.created_at,
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        });
        assert!(
            is_programmatic_visuals(&proj),
            "audio/document-only media pool should remain programmatic visuals"
        );

        proj.media_pool.push(MediaAsset {
            id: "img1".to_string(),
            name: "still.png".to_string(),
            path: "/tmp/still.png".to_string(),
            kind: MediaKind::Image,
            role_hint: "broll".to_string(),
            added_at: proj.created_at,
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        });
        assert!(
            !is_programmatic_visuals(&proj),
            "image media should disable programmatic visuals"
        );

        proj.media_pool.pop();
        proj.media_pool.push(MediaAsset {
            id: "v1".to_string(),
            name: "clip.mp4".to_string(),
            path: "/tmp/clip.mp4".to_string(),
            kind: MediaKind::Video,
            role_hint: "aroll".to_string(),
            added_at: proj.created_at,
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        });
        assert!(
            !is_programmatic_visuals(&proj),
            "video media should disable programmatic visuals"
        );
    }
}
