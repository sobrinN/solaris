mod checks;
mod repair;
mod vision;

use std::collections::HashSet;
use std::sync::atomic::{AtomicU32, Ordering};

use chrono::Utc;
use solaris_core_ir::{
    AgentRole, BrandPlaybook, CommandMeta, MAX_BATCH_COMMANDS, Project, QaCheckItem, QaReport,
    QaSeverity, SavedCodeAsset, TimelineCommand,
};
use tokio_util::sync::CancellationToken;

use crate::backend::SolarisBackend;
use crate::openrouter::OpenRouterClient;
use crate::swarm::TrackLockGuard;

use checks::{
    check_and_fix_audio, check_and_fix_log_grade, check_and_fix_safe_zones,
    check_gfx_dom_and_contrast, check_gfx_lint, check_overlay_cut_overhangs, check_timeline_pacing,
};
use repair::repair_gfx_clips_from_vision;
use vision::{VisionClipFix, VisionQaInspection, inspect_playback_frames};

pub const QA_PASS_SCORE: u8 = 80;

pub fn qa_meets_contract(report: &QaReport) -> bool {
    report.passed && report.score >= QA_PASS_SCORE
}

pub type QaProgressCallback<'a> = &'a (dyn Fn(f32, String) + Send + Sync);
pub type QaRoundReportCallback<'a> = &'a (dyn Fn(&QaReport, usize) + Send + Sync);

#[derive(Default)]
pub struct QaPassOptions<'a> {
    pub specialist_errors: &'a [String],
    pub director_supports_reasoning: bool,
    pub on_progress: Option<QaProgressCallback<'a>>,
    pub on_round_report: Option<QaRoundReportCallback<'a>>,
}

impl std::fmt::Debug for QaPassOptions<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QaPassOptions")
            .field("specialist_errors", &self.specialist_errors)
            .field(
                "director_supports_reasoning",
                &self.director_supports_reasoning,
            )
            .field("has_on_progress", &self.on_progress.is_some())
            .field("has_on_round_report", &self.on_round_report.is_some())
            .finish()
    }
}

pub async fn run_qa_pass(
    backend: &dyn SolarisBackend,
    openrouter: Option<&OpenRouterClient>,
    vision_model: Option<(&str, &[String])>,
    project_id: &str,
    auto_fix: bool,
    cancel: &CancellationToken,
    ops_counter: Option<&AtomicU32>,
) -> QaReport {
    run_qa_pass_with_options(
        backend,
        openrouter,
        vision_model,
        project_id,
        auto_fix,
        cancel,
        ops_counter,
        QaPassOptions::default(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn run_qa_pass_with_options(
    backend: &dyn SolarisBackend,
    openrouter: Option<&OpenRouterClient>,
    vision_model: Option<(&str, &[String])>,
    project_id: &str,
    auto_fix: bool,
    cancel: &CancellationToken,
    ops_counter: Option<&AtomicU32>,
    options: QaPassOptions<'_>,
) -> QaReport {
    let _ = backend
        .emit_cursor_pulse(
            project_id,
            "inspector-01",
            AgentRole::Inspector,
            "program.stage",
            "inspecting timeline & audio",
        )
        .await;

    let mut checks = Vec::new();
    let mut auto_fixes_applied: u32 = 0;

    for (idx, err) in options.specialist_errors.iter().enumerate() {
        if !err.trim().is_empty() {
            checks.push(QaCheckItem {
                id: format!("specialist-error-{idx}"),
                category: "swarm".to_string(),
                severity: QaSeverity::Issue,
                message: format!("Specialist reported an error: {err}"),
                time_sec: None,
                auto_fixed: false,
                ..Default::default()
            });
        }
    }

    let mut project = match backend.get_project(project_id).await {
        Ok(p) => p,
        Err(err) => {
            checks.push(QaCheckItem {
                id: "project-load".to_string(),
                category: "timeline".to_string(),
                severity: QaSeverity::Issue,
                message: format!("Failed to load project for QA: {err}"),
                time_sec: None,
                auto_fixed: false,
                ..Default::default()
            });
            return finalize_report(checks, 0, 0, None);
        }
    };

    let brand = backend.get_brand(&project.brand_playbook_id).await.ok();
    let assets = backend.list_assets().await.unwrap_or_default();

    let report_progress = |frac: f32, label: &str| {
        if let Some(cb) = options.on_progress {
            cb(frac.clamp(0.0, 1.0), label.to_string());
        }
    };
    report_progress(
        0.05,
        "Inspector verifying timeline pacing, color & -14 LUFS",
    );

    // 1. Timeline completeness, gaps & Log-to-Rec.709 recovery
    if !cancel.is_cancelled() {
        let total_clips: usize = project.tracks.iter().map(|t| t.clips.len()).sum();
        if total_clips == 0 {
            checks.push(QaCheckItem {
                id: "timeline-empty".to_string(),
                category: "timeline".to_string(),
                severity: QaSeverity::Issue,
                message: format!(
                    "Timeline has 0 clips placed across all {} tracks.",
                    project.tracks.len()
                ),
                time_sec: Some(0.0),
                auto_fixed: false,
                ..Default::default()
            });
        } else {
            check_timeline_pacing(&project, &mut checks);
            if check_and_fix_log_grade(
                backend,
                &mut project,
                brand.as_ref().and_then(|b| b.default_lut.as_deref()),
                auto_fix,
                ops_counter,
                &mut auto_fixes_applied,
                &mut checks,
            )
            .await
                && let Ok(updated) = backend.get_project(project_id).await
            {
                project = updated;
            }
        }
    }

    // 2. Audio -14 LUFS & music ducking
    if !cancel.is_cancelled() {
        check_and_fix_audio(
            backend,
            &mut project,
            auto_fix,
            cancel,
            ops_counter,
            &mut auto_fixes_applied,
            &mut checks,
        )
        .await;
    }

    // 3. Social 9:16 safe-zone & caption/GFX overlap
    if !cancel.is_cancelled() {
        check_and_fix_safe_zones(
            backend,
            &mut project,
            &assets,
            auto_fix,
            cancel,
            ops_counter,
            &mut auto_fixes_applied,
            &mut checks,
        )
        .await;
    }

    // 4 & 5. Deterministic GFX HTML lint + cut-overhang check, followed by concurrent
    // Chromium CDP DOM/motion/WCAG-contrast audit and playback frame / Vision QA inspection.
    let (dom_clip_fixes, mut vision_res) = if !cancel.is_cancelled() {
        check_gfx_lint(&project, &assets, &mut checks);
        check_overlay_cut_overhangs(&project, &assets, &mut checks);
        report_progress(
            0.25,
            "Inspector capturing playback frames & running Vision QA",
        );
        let stage = run_dom_and_vision_checks(
            backend,
            openrouter,
            vision_model,
            options.director_supports_reasoning,
            &project,
            brand.as_ref(),
            &assets,
            None,
            cancel,
        )
        .await;
        checks.extend(stage.dom_checks);
        checks.extend(stage.vision_checks);
        (stage.dom_clip_fixes, stage.vision)
    } else {
        (Vec::new(), VisionQaInspection::default())
    };
    if !dom_clip_fixes.is_empty() {
        let mut seen_fixes: HashSet<(String, String)> = vision_res
            .clip_fixes
            .iter()
            .map(|f| (f.clip_id.trim().to_string(), f.defect.trim().to_string()))
            .collect();
        for fix in dom_clip_fixes {
            if seen_fixes.insert((
                fix.clip_id.trim().to_string(),
                fix.defect.trim().to_string(),
            )) {
                vision_res.clip_fixes.push(fix);
            }
        }
    }
    let mut total_frames_inspected = vision_res.frames_inspected;
    let mut current_report = finalize_report(
        checks.clone(),
        total_frames_inspected,
        auto_fixes_applied,
        vision_res.multimodal_summary.clone(),
    );
    if !cancel.is_cancelled() {
        if let Some(cb) = options.on_round_report {
            cb(&current_report, 0);
        }
        report_progress(
            0.55,
            &format!(
                "Inspector baseline QA {}/100 (target >= {QA_PASS_SCORE}/100)",
                current_report.score
            ),
        );
    }

    // 6. Closed-loop visual auto-repair: when Repair/auto_fix is enabled and QA has not yet
    // cleared >= 80/100 with 0 issues, patch failing G1 HTML (both issues AND warnings) in place
    // and re-verify ONLY the repaired clips (up to 3 rounds, with regression rollback).
    const MAX_VISUAL_REPAIR_ROUNDS: usize = 3;
    let mut repaired_clip_ids: HashSet<String> = HashSet::new();
    if auto_fix
        && !cancel.is_cancelled()
        && !qa_meets_contract(&current_report)
        && let (Some(client), Some(vmodel)) = (openrouter, vision_model)
        && client.is_configured()
    {
        let mut zero_gain_streak = 0u8;
        for repair_round in 1..=MAX_VISUAL_REPAIR_ROUNDS {
            if cancel.is_cancelled() || qa_meets_contract(&current_report) {
                break;
            }
            let active_fixes = vision_res.clip_fixes.clone();
            if active_fixes.is_empty() {
                break;
            }

            let repair_frac = match repair_round {
                1 => 0.62,
                2 => 0.78,
                _ => 0.90,
            };
            report_progress(
                repair_frac,
                &format!(
                    "Inspector QA {}/100 -> repairing {} defect(s) (pass {repair_round}/{MAX_VISUAL_REPAIR_ROUNDS})",
                    current_report.score,
                    active_fixes.len()
                ),
            );

            let pre_checks = checks.clone();
            let pre_fixes = vision_res.clip_fixes.clone();
            let pre_auto_fixes = auto_fixes_applied;
            let pre_score = current_report.score;
            let pre_issues = current_report
                .checks
                .iter()
                .filter(|c| c.severity == QaSeverity::Issue)
                .count();
            let pre_warns = current_report
                .checks
                .iter()
                .filter(|c| c.severity == QaSeverity::Warning)
                .count();

            let round_repair_ops = AtomicU32::new(0);
            let round_repaired_ids = repair_gfx_clips_from_vision(
                backend,
                client,
                vmodel,
                options.director_supports_reasoning,
                &project,
                brand.as_ref(),
                &active_fixes,
                &vision_res.captured_by_clip,
                repair_round,
                cancel,
                Some(&round_repair_ops),
                &mut repaired_clip_ids,
                &mut auto_fixes_applied,
                &mut checks,
            )
            .await;

            if round_repaired_ids.is_empty() || cancel.is_cancelled() {
                let committed = round_repair_ops.load(Ordering::Relaxed);
                if committed > 0
                    && let Some(counter) = ops_counter
                {
                    counter.fetch_add(committed, Ordering::Relaxed);
                }
                break;
            }
            let Ok(updated) = backend.get_project(project_id).await else {
                break;
            };
            project = updated;

            let verify_frac = (repair_frac + 0.08).min(0.97);
            report_progress(
                verify_frac,
                &format!(
                    "Inspector re-verifying {} repaired scene(s) (pass {repair_round})",
                    round_repaired_ids.len()
                ),
            );

            let round_set: HashSet<String> = round_repaired_ids.into_iter().collect();
            let verified_stage = run_dom_and_vision_checks(
                backend,
                openrouter,
                vision_model,
                options.director_supports_reasoning,
                &project,
                brand.as_ref(),
                &assets,
                Some(&round_set),
                cancel,
            )
            .await;
            let mut verify_checks = Vec::with_capacity(
                verified_stage.dom_checks.len() + verified_stage.vision_checks.len(),
            );
            verify_checks.extend(verified_stage.dom_checks);
            verify_checks.extend(verified_stage.vision_checks);
            let verified_dom_fixes = verified_stage.dom_clip_fixes;
            let verified = verified_stage.vision;

            total_frames_inspected = total_frames_inspected.max(verified.frames_inspected);
            for (cid, frame) in verified.captured_by_clip {
                vision_res.captured_by_clip.insert(cid, frame);
            }

            let untouched_fixes = merge_post_repair_checks(
                &mut checks,
                vision_res.clip_fixes,
                &round_set,
                verify_checks,
                verified_dom_fixes,
                verified.clip_fixes,
            );
            vision_res.clip_fixes = untouched_fixes;
            if verified.multimodal_summary.is_some() {
                vision_res.multimodal_summary = verified.multimodal_summary;
            }

            let candidate_report = finalize_report(
                checks.clone(),
                total_frames_inspected,
                auto_fixes_applied,
                vision_res.multimodal_summary.clone(),
            );
            let cand_issues = candidate_report
                .checks
                .iter()
                .filter(|c| c.severity == QaSeverity::Issue)
                .count();
            let cand_warns = candidate_report
                .checks
                .iter()
                .filter(|c| c.severity == QaSeverity::Warning)
                .count();
            let regressed = cand_issues > pre_issues
                || (cand_issues == pre_issues && candidate_report.score < pre_score)
                || (cand_issues == pre_issues
                    && candidate_report.score == pre_score
                    && cand_warns > pre_warns);
            if regressed {
                let rollback_ops = round_repair_ops.load(Ordering::Relaxed);
                for _ in 0..rollback_ops {
                    let _ = backend.undo(project_id).await;
                }
                backend.emit_log(solaris_core_ir::LogEntry {
                    id: uuid::Uuid::new_v4().to_string(),
                    timestamp: Utc::now(),
                    level: solaris_core_ir::LogLevel::Warn,
                    source: "qa".to_string(),
                    project_id: Some(project_id.to_string()),
                    run_id: None,
                    agent_id: Some("inspector-01".to_string()),
                    message: format!(
                        "Inspector rolled back regressive GFX repair pass {repair_round} ({pre_score}/100 -> {}/100)",
                        candidate_report.score
                    ),
                    details: None,
                });
                checks = pre_checks;
                vision_res.clip_fixes = pre_fixes;
                auto_fixes_applied = pre_auto_fixes;
                break;
            }
            let committed = round_repair_ops.load(Ordering::Relaxed);
            if committed > 0
                && let Some(counter) = ops_counter
            {
                counter.fetch_add(committed, Ordering::Relaxed);
            }

            if cand_issues == pre_issues
                && candidate_report.score == pre_score
                && vision_res.clip_fixes.len() >= pre_fixes.len()
            {
                zero_gain_streak += 1;
            } else {
                zero_gain_streak = 0;
            }
            current_report = candidate_report;
            if let Some(cb) = options.on_round_report {
                cb(&current_report, repair_round);
            }
            if zero_gain_streak >= 2 {
                break;
            }
        }
    }

    if cancel.is_cancelled() {
        checks.push(QaCheckItem {
            id: "qa-cancelled".to_string(),
            category: "qa".to_string(),
            severity: QaSeverity::Warning,
            message: "QA pass was cancelled before completion.".to_string(),
            time_sec: None,
            auto_fixed: false,
            ..Default::default()
        });
    } else {
        report_progress(1.0, "Inspector finalizing Stage-3 QA report");
    }

    finalize_report(
        checks,
        total_frames_inspected,
        auto_fixes_applied,
        vision_res.multimodal_summary,
    )
}

struct DomAndVisionOutcome {
    dom_checks: Vec<QaCheckItem>,
    dom_clip_fixes: Vec<VisionClipFix>,
    vision_checks: Vec<QaCheckItem>,
    vision: VisionQaInspection,
}

#[allow(clippy::too_many_arguments)]
async fn run_dom_and_vision_checks(
    backend: &dyn SolarisBackend,
    openrouter: Option<&OpenRouterClient>,
    vision_model: Option<(&str, &[String])>,
    director_supports_reasoning: bool,
    project: &Project,
    brand: Option<&BrandPlaybook>,
    assets: &[SavedCodeAsset],
    only_clip_ids: Option<&HashSet<String>>,
    cancel: &CancellationToken,
) -> DomAndVisionOutcome {
    let mut dom_checks = Vec::new();
    let mut vision_checks = Vec::new();

    // Use tokio::join! (not try_join!) so a failure or skip in one stage never aborts
    // or suppresses findings from the sibling stage.
    let (dom_clip_fixes, vision) = tokio::join!(
        check_gfx_dom_and_contrast(
            backend,
            project,
            brand,
            assets,
            only_clip_ids,
            cancel,
            &mut dom_checks,
        ),
        inspect_playback_frames(
            backend,
            openrouter,
            vision_model,
            director_supports_reasoning,
            project,
            only_clip_ids,
            cancel,
            &mut vision_checks,
        ),
    );

    DomAndVisionOutcome {
        dom_checks,
        dom_clip_fixes,
        vision_checks,
        vision,
    }
}

pub(super) struct BatchTrackCommand {
    pub track_id: String,
    pub command: TimelineCommand,
}

pub(super) struct BatchCommitResult {
    pub committed: Vec<bool>,
    pub updated_project: Option<Project>,
}

pub(super) async fn apply_locked_op_tracks_with_project(
    backend: &dyn SolarisBackend,
    project_id: &str,
    track_ids: &[&str],
    command: TimelineCommand,
    reason: &str,
    ops_counter: Option<&AtomicU32>,
) -> Option<Project> {
    let Ok(guard) = TrackLockGuard::acquire_ref(
        backend,
        project_id,
        track_ids,
        "inspector-01",
        AgentRole::Inspector,
    )
    .await
    else {
        return None;
    };
    let updated = backend
        .apply_op(project_id, command, qa_meta(reason))
        .await
        .ok()
        .map(|(_, project)| project);
    if updated.is_some()
        && let Some(counter) = ops_counter
    {
        counter.fetch_add(1, Ordering::Relaxed);
    }
    guard.release().await;
    updated
}

pub(super) async fn apply_locked_op_tracks(
    backend: &dyn SolarisBackend,
    project_id: &str,
    track_ids: &[&str],
    command: TimelineCommand,
    reason: &str,
    ops_counter: Option<&AtomicU32>,
) -> bool {
    apply_locked_op_tracks_with_project(
        backend,
        project_id,
        track_ids,
        command,
        reason,
        ops_counter,
    )
    .await
    .is_some()
}

pub(super) async fn apply_locked_batch_commands(
    backend: &dyn SolarisBackend,
    project_id: &str,
    items: &[BatchTrackCommand],
    summary: &str,
    reason: &str,
    cancel: &CancellationToken,
    ops_counter: Option<&AtomicU32>,
) -> BatchCommitResult {
    let mut committed = vec![false; items.len()];
    let mut updated_project: Option<Project> = None;

    if items.is_empty() {
        return BatchCommitResult {
            committed,
            updated_project,
        };
    }

    for (chunk_idx, chunk) in items.chunks(MAX_BATCH_COMMANDS).enumerate() {
        if cancel.is_cancelled() {
            break;
        }
        let chunk_start = chunk_idx * MAX_BATCH_COMMANDS;
        let mut track_ids: Vec<&str> = Vec::new();
        let mut commands: Vec<TimelineCommand> = Vec::with_capacity(chunk.len());
        let mut chunk_indices: Vec<usize> = Vec::with_capacity(chunk.len());

        for (offset, item) in chunk.iter().enumerate() {
            if matches!(item.command, TimelineCommand::Batch { .. }) {
                continue;
            }
            if !track_ids.contains(&item.track_id.as_str()) {
                track_ids.push(item.track_id.as_str());
            }
            commands.push(item.command.clone());
            chunk_indices.push(chunk_start + offset);
        }

        if commands.is_empty() {
            continue;
        }

        let batch = TimelineCommand::Batch {
            commands,
            summary: Some(summary.to_string()),
        };

        if let Some(project) = apply_locked_op_tracks_with_project(
            backend,
            project_id,
            &track_ids,
            batch,
            reason,
            ops_counter,
        )
        .await
        {
            for idx in chunk_indices {
                committed[idx] = true;
            }
            updated_project = Some(project);
            continue;
        }

        // If a multi-track batch failed (e.g. lock acquisition failure on one track),
        // fall back to one batched commit per track ID so unlocked tracks still receive fixes.
        if track_ids.len() <= 1 {
            continue;
        }

        for tid in track_ids {
            if cancel.is_cancelled() {
                break;
            }
            let mut per_track_cmds: Vec<TimelineCommand> = Vec::new();
            let mut per_track_indices: Vec<usize> = Vec::new();
            for (offset, item) in chunk.iter().enumerate() {
                if item.track_id != tid || matches!(item.command, TimelineCommand::Batch { .. }) {
                    continue;
                }
                per_track_cmds.push(item.command.clone());
                per_track_indices.push(chunk_start + offset);
            }
            if per_track_cmds.is_empty() {
                continue;
            }
            let per_track_batch = TimelineCommand::Batch {
                commands: per_track_cmds,
                summary: Some(format!("{summary} ({tid})")),
            };
            if let Some(project) = apply_locked_op_tracks_with_project(
                backend,
                project_id,
                &[tid],
                per_track_batch,
                reason,
                ops_counter,
            )
            .await
            {
                for idx in per_track_indices {
                    committed[idx] = true;
                }
                updated_project = Some(project);
            }
        }
    }

    BatchCommitResult {
        committed,
        updated_project,
    }
}

pub(super) async fn apply_locked_op(
    backend: &dyn SolarisBackend,
    project_id: &str,
    track_id: &str,
    command: TimelineCommand,
    reason: &str,
    ops_counter: Option<&AtomicU32>,
) -> bool {
    apply_locked_op_tracks(
        backend,
        project_id,
        &[track_id],
        command,
        reason,
        ops_counter,
    )
    .await
}

fn qa_meta(reason: &str) -> CommandMeta {
    CommandMeta {
        agent_id: "inspector-01".to_string(),
        role: AgentRole::Inspector,
        reason: Some(reason.to_string()),
    }
}

fn is_non_gfx_vision_role_code(code: Option<&str>) -> bool {
    matches!(
        code,
        Some("vision_role_caps" | "vision_role_grade" | "vision_role_b_roll" | "vision_role_razor")
    )
}

fn parse_first_usize(text: &str) -> Option<usize> {
    text.split(|c: char| !c.is_ascii_digit())
        .find(|s| !s.is_empty())
        .and_then(|s| s.parse::<usize>().ok())
}

fn parse_reverify_frame_count(text: &str) -> Option<usize> {
    text.split("re-verified").nth(1).and_then(parse_first_usize)
}

fn merge_post_repair_checks(
    checks: &mut Vec<QaCheckItem>,
    prior_fixes: Vec<VisionClipFix>,
    round_set: &HashSet<String>,
    verify_checks: Vec<QaCheckItem>,
    verified_dom_fixes: Vec<VisionClipFix>,
    verified_clip_fixes: Vec<VisionClipFix>,
) -> Vec<VisionClipFix> {
    let mut untouched_fixes = Vec::new();
    let mut seen_untouched: HashSet<(String, String)> = HashSet::new();
    for fix in prior_fixes {
        let cid = fix.clip_id.trim().to_string();
        if !round_set.contains(&cid) && seen_untouched.insert((cid, fix.defect.trim().to_string()))
        {
            untouched_fixes.push(fix);
        }
    }

    let verify_covered_full_timeline = verify_checks.iter().any(|c| c.id == "visual-frame-capture");
    checks.retain(|c| {
        if verify_covered_full_timeline && c.id == "visual-frame-capture" {
            return false;
        }
        if c.id.starts_with("vision-unresolved-") {
            return false;
        }
        if c.id.starts_with("dom-audit-") {
            return !c
                .clip_id
                .as_deref()
                .is_some_and(|cid| round_set.contains(cid));
        }
        if c.id.starts_with("vision-issue-") || c.id.starts_with("vision-warn-") {
            if verify_covered_full_timeline {
                return false;
            }
            if let Some(cid) = c.clip_id.as_deref() {
                return !round_set.contains(cid);
            }
            if !round_set.is_empty()
                && matches!(c.category.as_str(), "visual" | "gfx")
                && !is_non_gfx_vision_role_code(c.code.as_deref())
            {
                return false;
            }
            return true;
        }
        true
    });

    let retained_vision_clips: HashSet<String> = checks
        .iter()
        .filter(|c| c.id.starts_with("vision-issue-") || c.id.starts_with("vision-warn-"))
        .filter_map(|c| c.clip_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();

    // Only emit vision-unresolved-* for Vision-QA fixes whose clip is not already retained under
    // dom-audit-* or vision-issue-*/vision-warn-*, so unrepaired clips are never double-counted.
    let mut unresolved_idx = 0usize;
    for f in &untouched_fixes {
        if f.from_dom_audit || retained_vision_clips.contains(f.clip_id.trim()) {
            continue;
        }
        checks.push(QaCheckItem {
            id: format!("vision-unresolved-{unresolved_idx}"),
            category: "visual".to_string(),
            severity: if f.severity.eq_ignore_ascii_case("issue") {
                QaSeverity::Issue
            } else {
                QaSeverity::Warning
            },
            message: format!("Clip '{}': {}", f.clip_id, f.defect),
            time_sec: None,
            auto_fixed: false,
            clip_id: (!f.clip_id.trim().is_empty()).then(|| f.clip_id.clone()),
            selector: f.selector.clone(),
            fix_hint: f.fix_hint.clone(),
            suggested_color: f.suggested_color.clone(),
            measured_ratio: f.measured_ratio,
            ..Default::default()
        });
        unresolved_idx += 1;
    }

    let mut reverified_frames_total = 0usize;
    let mut used_ids: HashSet<String> = checks.iter().map(|c| c.id.clone()).collect();
    for mut vc in verify_checks {
        if vc.id == "visual-frame-reverify" {
            reverified_frames_total += parse_first_usize(&vc.message).unwrap_or(0);
            continue;
        }
        if used_ids.contains(&vc.id) {
            let base = vc.id.clone();
            let mut suffix = 1usize;
            while used_ids.contains(&format!("{base}-v{suffix}")) {
                suffix += 1;
            }
            vc.id = format!("{base}-v{suffix}");
        }
        used_ids.insert(vc.id.clone());
        checks.push(vc);
    }

    if reverified_frames_total > 0 {
        if let Some(capture_item) = checks.iter_mut().find(|c| c.id == "visual-frame-capture") {
            let initial_frames = parse_first_usize(&capture_item.message).unwrap_or(0);
            let prev_reverified = parse_reverify_frame_count(&capture_item.message).unwrap_or(0);
            let cumulative_reverified = prev_reverified + reverified_frames_total;
            capture_item.message = format!(
                "Captured {initial_frames} timeline frame(s) in initial audit and re-verified {cumulative_reverified} repaired clip frame(s)."
            );
        } else {
            checks.push(QaCheckItem {
                id: "visual-frame-capture".to_string(),
                category: "visual".to_string(),
                severity: QaSeverity::Pass,
                message: format!("Re-verified {reverified_frames_total} repaired clip frame(s)."),
                time_sec: None,
                auto_fixed: false,
                ..Default::default()
            });
        }
    }

    for dom_fix in verified_dom_fixes {
        if seen_untouched.insert((
            dom_fix.clip_id.trim().to_string(),
            dom_fix.defect.trim().to_string(),
        )) {
            untouched_fixes.push(dom_fix);
        }
    }
    for vf in verified_clip_fixes {
        if seen_untouched.insert((vf.clip_id.trim().to_string(), vf.defect.trim().to_string())) {
            untouched_fixes.push(vf);
        }
    }
    untouched_fixes
}

fn finalize_report(
    checks: Vec<QaCheckItem>,
    frames_inspected: usize,
    auto_fixes_applied: u32,
    multimodal_summary: Option<String>,
) -> QaReport {
    let mut score: i32 = 100;
    let mut issue_count = 0usize;
    let mut warning_penalty: i32 = 0;
    let cancelled = checks.iter().any(|c| c.id == "qa-cancelled");
    for item in &checks {
        match item.severity {
            QaSeverity::Issue => {
                issue_count += 1;
                score -= if item.id == "visuals-empty" || item.id == "timeline-empty" {
                    40
                } else {
                    15
                };
            }
            QaSeverity::Warning => {
                warning_penalty = (warning_penalty + 5).min(25);
            }
            QaSeverity::Pass | QaSeverity::Fixed => {}
        }
    }
    score -= warning_penalty;
    if issue_count > 0 {
        score = score.min(65);
    }
    let clamped = score.clamp(0, 100) as u8;
    QaReport {
        passed: !cancelled && issue_count == 0 && clamped >= QA_PASS_SCORE,
        score: clamped,
        frames_inspected,
        auto_fixes_applied,
        checks,
        multimodal_summary,
        checked_at: Utc::now(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{BoxFuture, CapturedFrame};
    use crate::error::AgentError;
    use crate::test_support::{TestBackendAdapter, TestBackendDelegate};
    use serde_json::json;
    use solaris_core_ir::{
        AspectPreset, AudioSettings, BrandPlaybook, CaptionBlock, CaptionPreset, CaptionWord, Clip,
        ClipKind, GfxInstance, MediaAsset, MediaIntelligenceManifest, MediaKind, OpResult, Project,
        ProjectEngine, SavedCodeAsset, Transform2D,
    };
    use std::collections::HashMap;
    use tokio::sync::RwLock;

    struct QaMockBackend {
        engine: RwLock<ProjectEngine>,
    }

    impl TestBackendDelegate for QaMockBackend {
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

        fn acquire_track_lock(
            &self,
            _pid: &str,
            tid: &str,
            aid: &str,
            role: AgentRole,
        ) -> BoxFuture<'_, Result<(), AgentError>> {
            let tid = tid.to_string();
            let aid = aid.to_string();
            Box::pin(async move {
                self.engine
                    .write()
                    .await
                    .acquire_track_lock(&tid, aid, role)
                    .map(|_| ())
                    .map_err(|e| AgentError::ToolError(e.to_string()))
            })
        }

        fn release_track_lock(
            &self,
            _pid: &str,
            tid: &str,
            aid: &str,
        ) -> BoxFuture<'_, Result<(), AgentError>> {
            let tid = tid.to_string();
            let aid = aid.to_string();
            Box::pin(async move {
                self.engine
                    .write()
                    .await
                    .release_track_lock(&tid, &aid)
                    .map(|_| ())
                    .map_err(|e| AgentError::ToolError(e.to_string()))
            })
        }

        fn capture_preview_frame(
            &self,
            _pid: &str,
            ts: f64,
        ) -> BoxFuture<'_, Result<CapturedFrame, AgentError>> {
            Box::pin(async move {
                Ok(CapturedFrame {
                    time_sec: ts,
                    width: 1080,
                    height: 1920,
                    png_base64: "iVBORw0KGgo=".to_string(),
                    note: "mock frame".to_string(),
                })
            })
        }

        fn list_brands(&self) -> BoxFuture<'_, Result<Vec<BrandPlaybook>, AgentError>> {
            Box::pin(async { Ok(vec![BrandPlaybook::solaris_default()]) })
        }

        fn get_brand(&self, _bid: &str) -> BoxFuture<'_, Result<BrandPlaybook, AgentError>> {
            Box::pin(async { Ok(BrandPlaybook::solaris_default()) })
        }
    }

    #[tokio::test]
    async fn qa_auto_fixes_log_grade_lufs_ducking_safezone_and_flags_bad_gfx() {
        let mut proj = Project::new_default("qa_test", AspectPreset::Vertical9x16);
        let pid = proj.id.clone();
        proj.media_pool.push(MediaAsset {
            id: "m1".to_string(),
            name: "slog3.mp4".to_string(),
            kind: MediaKind::Video,
            role_hint: "a_roll".to_string(),
            path: "/tmp/s.mp4".to_string(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                analyzed: true,
                duration_sec: 8.0,
                is_log_footage: true,
                has_audio: true,
                integrated_lufs: Some(-21.0),
                ..MediaIntelligenceManifest::default()
            }),
        });
        proj.media_pool.push(MediaAsset {
            id: "m2".to_string(),
            name: "music.wav".to_string(),
            kind: MediaKind::Audio,
            role_hint: "music".to_string(),
            path: "/tmp/m.wav".to_string(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                analyzed: true,
                duration_sec: 8.0,
                has_audio: true,
                ..MediaIntelligenceManifest::default()
            }),
        });

        let mut engine = ProjectEngine::new(proj);
        let meta = CommandMeta::default();
        engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "v1".into(),
                    clip: Clip {
                        id: "c_v1".into(),
                        label: "A-Roll".into(),
                        start_sec: 0.0,
                        duration_sec: 6.0,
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
        engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "a2".into(),
                    clip: Clip {
                        id: "c_a2".into(),
                        label: "Beat".into(),
                        start_sec: 0.0,
                        duration_sec: 6.0,
                        source_in_sec: 0.0,
                        transform: Transform2D::default(),
                        audio: AudioSettings::default(),
                        payload: ClipKind::Media {
                            media_id: "m2".into(),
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
        engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "t1".into(),
                    clip: Clip {
                        id: "c_cap".into(),
                        label: "Low Cap".into(),
                        start_sec: 0.5,
                        duration_sec: 2.0,
                        source_in_sec: 0.0,
                        transform: Transform2D {
                            y: 0.45, // outside 80% safe zone -> clamped to 0.32
                            ..Transform2D::default()
                        },
                        audio: AudioSettings::default(),
                        payload: ClipKind::Caption {
                            caption: CaptionBlock {
                                words: std::sync::Arc::new(vec![CaptionWord {
                                    text: "HI".into(),
                                    start_sec: 0.5,
                                    end_sec: 1.5,
                                }]),
                                preset: CaptionPreset::NeonGlow,
                                font_family: "Sora".into(),
                                highlight_color: "#F7B733".into(),
                            },
                        },
                        transition_in: None,
                        playback_rate: None,
                        speed_ramp: None,
                    },
                },
                meta.clone(),
            )
            .unwrap();
        engine
            .apply(
                TimelineCommand::PlaceGfx {
                    track_id: "g1".into(),
                    clip_id: "c_gfx".into(),
                    label: "Bad Script GFX".into(),
                    start_sec: 0.5,
                    duration_sec: 2.0,
                    gfx: GfxInstance {
                        asset_id: None,
                        props: json!({}),
                        inline_html: Some(
                            r#"<script src="https://evil.test/x.js"></script>"#.to_string().into(),
                        ),
                        motion_assertions: Vec::new(),
                    },
                },
                meta,
            )
            .unwrap();

        let backend = TestBackendAdapter(QaMockBackend {
            engine: RwLock::new(engine),
        });
        let report = run_qa_pass(
            &backend,
            None,
            None,
            &pid,
            true,
            &CancellationToken::new(),
            None,
        )
        .await;

        // 3 footage anchors (0.5s, 3.0s, 5.1s) + 1 G1 overlay settled midpoint (1.86s) = 4 frames
        assert_eq!(report.frames_inspected, 4);
        assert!(report.auto_fixes_applied >= 4);
        assert!(!report.passed);

        let guard = backend.engine.read().await;
        assert_eq!(guard.track_locks(), &HashMap::new());
        let p = guard.project();
        assert!(p.active_grade.contrast > 1.1);
        let a2_clip = &p.tracks.iter().find(|t| t.id == "a2").unwrap().clips[0];
        assert!(a2_clip.audio.ducking_enabled);
        let t1_clip = &p.tracks.iter().find(|t| t.id == "t1").unwrap().clips[0];
        assert!(t1_clip.transform.y <= 0.32);
    }

    #[tokio::test]
    async fn qa_offsets_colliding_gfx_to_opposite_band_and_uses_updated_caption_y() {
        let proj = Project::new_default("qa_overlap", AspectPreset::Vertical9x16);
        let pid = proj.id.clone();
        let mut engine = ProjectEngine::new(proj);
        let meta = CommandMeta::default();

        // Caption initially out of bounds at y = -0.45 (clamped to -0.32),
        // and GFX sitting at y = -0.28 (within 0.08 of -0.32!)
        engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "t1".into(),
                    clip: Clip {
                        id: "c_cap_top".into(),
                        label: "Top Cap".into(),
                        start_sec: 0.0,
                        duration_sec: 2.0,
                        source_in_sec: 0.0,
                        transform: Transform2D {
                            y: -0.45,
                            ..Transform2D::default()
                        },
                        audio: AudioSettings::default(),
                        payload: ClipKind::Caption {
                            caption: CaptionBlock {
                                words: std::sync::Arc::new(vec![CaptionWord {
                                    text: "TOP".into(),
                                    start_sec: 0.0,
                                    end_sec: 1.5,
                                }]),
                                preset: CaptionPreset::Minimal,
                                font_family: "Sora".into(),
                                highlight_color: "#F05A00".into(),
                            },
                        },
                        transition_in: None,
                        playback_rate: None,
                        speed_ramp: None,
                    },
                },
                meta.clone(),
            )
            .unwrap();
        engine
            .apply(
                TimelineCommand::PlaceGfx {
                    track_id: "g1".into(),
                    clip_id: "c_gfx_top".into(),
                    label: "Top GFX".into(),
                    start_sec: 0.0,
                    duration_sec: 2.0,
                    gfx: GfxInstance {
                        asset_id: None,
                        props: json!({}),
                        inline_html: Some(
                            r#"<div class="clip" data-start="0" data-duration="2" style="color:var(--brand-ink);">Hi</div>"#
                                .to_string().into(),
                        ),
                        motion_assertions: Vec::new(),
                    },
                },
                meta.clone(),
            )
            .unwrap();
        engine
            .apply(
                TimelineCommand::UpdateClipTransform {
                    track_id: "g1".into(),
                    clip_id: "c_gfx_top".into(),
                    transform: Transform2D {
                        y: -0.28,
                        ..Transform2D::default()
                    },
                },
                meta,
            )
            .unwrap();

        let backend = TestBackendAdapter(QaMockBackend {
            engine: RwLock::new(engine),
        });
        let report = run_qa_pass(
            &backend,
            None,
            None,
            &pid,
            true,
            &CancellationToken::new(),
            None,
        )
        .await;

        assert!(report.auto_fixes_applied >= 2);
        let guard = backend.engine.read().await;
        let p = guard.project();
        let cap_y = p.tracks.iter().find(|t| t.id == "t1").unwrap().clips[0]
            .transform
            .y;
        let gfx_y = p.tracks.iter().find(|t| t.id == "g1").unwrap().clips[0]
            .transform
            .y;
        assert!((cap_y - (-0.32)).abs() < 1e-6);
        // Because caption is in upper half (< 0.0), GFX must move to lower band (+0.22)
        assert!((gfx_y - 0.22).abs() < 1e-6);
    }

    #[tokio::test]
    async fn qa_recognizes_fx_track_grade_clip_for_log_footage() {
        let mut proj = Project::new_default("qa_fx_grade", AspectPreset::Vertical9x16);
        let pid = proj.id.clone();
        proj.media_pool.push(MediaAsset {
            id: "m1".to_string(),
            name: "slog3.mp4".to_string(),
            kind: MediaKind::Video,
            role_hint: "a_roll".to_string(),
            path: "/tmp/s.mp4".to_string(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                analyzed: true,
                duration_sec: 5.0,
                is_log_footage: true,
                ..MediaIntelligenceManifest::default()
            }),
        });
        let mut engine = ProjectEngine::new(proj);
        let meta = CommandMeta::default();
        engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "v1".into(),
                    clip: Clip {
                        id: "c_v1".into(),
                        label: "Log".into(),
                        start_sec: 0.0,
                        duration_sec: 5.0,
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
        engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "fx".into(),
                    clip: Clip {
                        id: "c_fx".into(),
                        label: "Rec709 FX".into(),
                        start_sec: 0.0,
                        duration_sec: 5.0,
                        source_in_sec: 0.0,
                        transform: Transform2D::default(),
                        audio: AudioSettings::default(),
                        payload: ClipKind::Grade {
                            grade: solaris_core_ir::ColorGrade {
                                contrast: 1.2,
                                saturation: 1.15,
                                ..solaris_core_ir::ColorGrade::default()
                            },
                        },
                        transition_in: None,
                        playback_rate: None,
                        speed_ramp: None,
                    },
                },
                meta,
            )
            .unwrap();

        let backend = TestBackendAdapter(QaMockBackend {
            engine: RwLock::new(engine),
        });
        let report = run_qa_pass(
            &backend,
            None,
            None,
            &pid,
            true,
            &CancellationToken::new(),
            None,
        )
        .await;
        assert_eq!(report.auto_fixes_applied, 0);
        assert!(
            report
                .checks
                .iter()
                .any(|c| c.id == "log-recovery" && c.severity == QaSeverity::Pass)
        );
    }

    #[tokio::test]
    async fn qa_fails_empty_visuals_preserves_full_canvas_gfx_and_parses_vision_issues() {
        // 1. Captions-only timeline with 0 visuals on V1/V2/G1 must fail QA with low score
        let project = Project::new_default("blank_canvas", AspectPreset::Vertical9x16);
        let pid = project.id.clone();
        let mut engine = ProjectEngine::new(project);
        let meta = CommandMeta {
            agent_id: "seed".into(),
            role: AgentRole::User,
            reason: Some("seed".into()),
        };
        engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "t1".into(),
                    clip: Clip {
                        id: "c_cap_1".into(),
                        label: "Skills make agents".into(),
                        start_sec: 0.0,
                        duration_sec: 4.0,
                        source_in_sec: 0.0,
                        transform: Transform2D {
                            y: 0.24,
                            ..Transform2D::default()
                        },
                        audio: AudioSettings::default(),
                        payload: ClipKind::Caption {
                            caption: CaptionBlock {
                                words: std::sync::Arc::new(vec![]),
                                preset: CaptionPreset::NeonGlow,
                                font_family: "Sora".into(),
                                highlight_color: "#F7B733".into(),
                            },
                        },
                        transition_in: None,
                        playback_rate: None,
                        speed_ramp: None,
                    },
                },
                meta.clone(),
            )
            .unwrap();

        let backend = TestBackendAdapter(QaMockBackend {
            engine: RwLock::new(engine),
        });
        let errs = vec!["gfx-01: truncated JSON".to_string()];
        let report = run_qa_pass_with_options(
            &backend,
            None,
            None,
            &pid,
            true,
            &CancellationToken::new(),
            None,
            QaPassOptions {
                specialist_errors: &errs,
                director_supports_reasoning: false,
                on_progress: None,
                on_round_report: None,
            },
        )
        .await;
        assert!(
            !report.passed,
            "blank canvas + specialist error must fail QA"
        );
        assert!(
            report.score <= 45,
            "expected low QA score on blank canvas, got {}",
            report.score
        );
        assert!(
            report
                .checks
                .iter()
                .any(|c| c.id == "visuals-empty" && c.severity == QaSeverity::Issue)
        );
        assert!(
            report
                .checks
                .iter()
                .any(|c| c.id == "specialist-error-0" && c.severity == QaSeverity::Issue)
        );

        // 2. Full-canvas G1 scene (100vw/100vh) overlapping caption at y=0.0 must NOT be shifted
        backend
            .apply_op(
                &pid,
                TimelineCommand::PlaceGfx {
                    track_id: "g1".into(),
                    clip_id: "g_full".into(),
                    label: "Full Canvas".into(),
                    start_sec: 0.0,
                    duration_sec: 4.0,
                    gfx: GfxInstance {
                        asset_id: None,
                        props: json!({}),
                        inline_html: Some(
                            "<div class=\"clip\" data-start=\"0\" data-duration=\"4\" style=\"position:fixed;inset:0;width:100vw;height:100vh;\">Scene</div>"
                                .to_string().into(),
                        ),
                        motion_assertions: Vec::new(),
                    },
                },
                meta.clone(),
            )
            .await
            .unwrap();
        backend
            .apply_op(
                &pid,
                TimelineCommand::UpdateClipTransform {
                    track_id: "t1".into(),
                    clip_id: "c_cap_1".into(),
                    transform: Transform2D {
                        y: 0.0,
                        ..Transform2D::default()
                    },
                },
                meta,
            )
            .await
            .unwrap();
        let report_full = run_qa_pass(
            &backend,
            None,
            None,
            &pid,
            true,
            &CancellationToken::new(),
            None,
        )
        .await;
        assert!(report_full.passed);
        let updated = backend.get_project(&pid).await.unwrap();
        let g_clip = updated
            .tracks
            .iter()
            .find(|t| t.id == "g1")
            .unwrap()
            .clips
            .iter()
            .find(|c| c.id == "g_full")
            .unwrap();
        assert!(
            (g_clip.transform.y - 0.0).abs() < 1e-6,
            "full-canvas G1 scene must stay at y=0.0, got {}",
            g_clip.transform.y
        );

        // 3. Vision QA parser maps critical issues to QaSeverity::Issue and warnings to Warning
        let (summary, vchecks) = vision::parse_vision_qa_output(
            r#"{"summary":"Black screen","issues":["Pitch-black background with no scene graphics"],"warnings":["Caption slightly small"]}"#,
        );
        assert_eq!(summary.as_deref(), Some("Black screen"));
        assert_eq!(vchecks.len(), 2);
        assert_eq!(vchecks[0].severity, QaSeverity::Issue);
        assert_eq!(vchecks[1].severity, QaSeverity::Warning);
    }

    #[test]
    fn pacing_early_gap_does_not_corrupt_g1_coverage_accumulation() {
        let mut proj = Project::new_default("gap_coverage", AspectPreset::Vertical9x16);
        let g1 = std::sync::Arc::make_mut(proj.tracks.iter_mut().find(|t| t.id == "g1").unwrap());
        // Clip 1: 0.0..2.0, 0.5s gap (2.0..2.5), Clip 2: 2.5..20.0 -> 19.5s / 20.0s = 97.5% coverage
        for (id, start, dur) in [("g1-a", 0.0, 2.0), ("g1-b", 2.5, 17.5)] {
            g1.clips.push(Clip {
                id: id.into(),
                label: id.into(),
                start_sec: start,
                duration_sec: dur,
                source_in_sec: 0.0,
                transform: Transform2D::default(),
                audio: AudioSettings::default(),
                payload: ClipKind::Gfx {
                    gfx: GfxInstance {
                        asset_id: None,
                        props: json!({}),
                        inline_html: Some(
                            r#"<div class="clip" data-start="0" data-duration="2">Scene</div>"#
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
        let mut checks = Vec::new();
        checks::check_timeline_pacing(&proj, &mut checks);
        assert!(
            checks
                .iter()
                .any(|c| c.id.starts_with("g1-gap-") && c.severity == QaSeverity::Warning),
            "expected g1 gap warning"
        );
        assert!(
            !checks.iter().any(|c| c.id == "g1-coverage-low"),
            "97.5% coverage must NOT emit g1-coverage-low, got: {checks:?}"
        );
    }

    #[test]
    fn full_canvas_gfx_distinguishes_fixed_viewport_from_floating_card_pseudoelement() {
        let fixed_clip = Clip {
            id: "full".into(),
            label: "Full".into(),
            start_sec: 0.0,
            duration_sec: 4.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: None,
                    props: json!({}),
                    inline_html: Some(
                        r#"<div class="clip" data-start="0" data-duration="4" style="position:fixed; top:0; left:0; right:0; bottom:0;">BG</div>"#
                            .to_string().into(),
                    ),
                    motion_assertions: Vec::new(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        };
        assert!(checks::is_full_canvas_gfx(&fixed_clip, &[]));

        let floating_card = Clip {
            id: "card".into(),
            label: "Card".into(),
            start_sec: 0.0,
            duration_sec: 4.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: None,
                    props: json!({}),
                    inline_html: Some(
                        r#"<style>.card { position: relative; width: 320px; } .card::before { content: ""; position: absolute; inset: 0; }</style><div class="clip card" data-start="0" data-duration="4">Card</div>"#
                            .to_string().into(),
                    ),
                    motion_assertions: Vec::new(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        };
        assert!(!checks::is_full_canvas_gfx(&floating_card, &[]));

        let saved_asset = SavedCodeAsset {
            id: "full-bg".into(),
            name: "Full BG".into(),
            category: "scenes".into(),
            tags: vec![],
            props_schema: json!({}),
            default_props: json!({}),
            html_source:
                r#"<div class="clip" data-start="0" data-duration="4" style="width:100vw;height:100dvh;">Asset BG</div>"#
                    .into(),
            default_duration_sec: 4.0,
            created_at: Utc::now(),
        };
        let asset_clip = Clip {
            id: "asset-full".into(),
            label: "Asset Full".into(),
            start_sec: 0.0,
            duration_sec: 4.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: Some("full-bg".into()),
                    props: json!({}),
                    inline_html: None,
                    motion_assertions: Vec::new(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        };
        assert!(checks::is_full_canvas_gfx(&asset_clip, &[saved_asset]));
    }

    #[test]
    fn vision_qa_parser_handles_empty_malformed_blank_entries_and_secret_scrubbing() {
        let (_, empty_checks) = vision::parse_vision_qa_output("   ");
        assert!(
            empty_checks
                .iter()
                .any(|c| c.id == "vision-qa-empty" && c.severity == QaSeverity::Warning)
        );

        let (_, malformed_checks) = vision::parse_vision_qa_output("{truncated");
        assert!(
            malformed_checks
                .iter()
                .any(|c| c.id == "vision-qa-parse-error" && c.severity == QaSeverity::Warning)
        );

        // Blank entries before real entries must be filtered BEFORE `.take(4)`
        let (_, filtered_checks) = vision::parse_vision_qa_output(
            r#"{"summary":"ok","issues":["", "  ", "i1", "i2", "i3", "i4", "i5"],"warnings":[]}"#,
        );
        assert_eq!(filtered_checks.len(), 4);
        assert_eq!(filtered_checks[0].message, "i1");
        assert_eq!(filtered_checks[3].message, "i4");

        let scrubbed =
            vision::scrub_secrets("HTTP 401 Authorization: Bearer sk-or-v1-abc123 key=sk-or-xyz_9");
        assert!(!scrubbed.contains("sk-or-"));
        assert!(scrubbed.contains("Bearer <redacted>"));

        let short_ts = vision::compute_sample_timestamps(0.0, 0.15);
        assert!(!short_ts.is_empty());
        for pair in short_ts.windows(2) {
            assert!(pair[1] > pair[0]);
        }
        assert!(*short_ts.last().unwrap() < 0.15);

        // Verify 0.4s cap for default span sampling vs 0.5s cap for footage anchor sampling
        let default_ts = vision::compute_sample_timestamps(0.0, 10.0);
        assert_eq!(default_ts.len(), 3);
        assert!((default_ts[0] - 0.4).abs() < 1e-9);
        assert!((default_ts[1] - 5.0).abs() < 1e-9);
        assert!((default_ts[2] - 8.5).abs() < 1e-9);

        let mut footage_proj = Project::new_default("footage_anchors", AspectPreset::Vertical9x16);
        let v1 = std::sync::Arc::make_mut(
            footage_proj
                .tracks
                .iter_mut()
                .find(|t| t.id == "v1")
                .unwrap(),
        );
        v1.clips.push(Clip {
            id: "v1-anchor".into(),
            label: "Footage".into(),
            start_sec: 0.0,
            duration_sec: 10.0,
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
        let footage_ts = vision::compute_project_sample_timestamps(&footage_proj, 0.0, 10.0);
        assert_eq!(footage_ts.len(), 3);
        assert!((footage_ts[0] - 0.5).abs() < 1e-9);
        assert!((footage_ts[1] - 5.0).abs() < 1e-9);
        assert!((footage_ts[2] - 8.5).abs() < 1e-9);
    }

    #[tokio::test]
    async fn qa_caps_score_on_hard_issue_marks_cancelled_failed_and_avoids_noop_overlap_fix() {
        // 1. Single hard issue caps score <= 65
        let report_hard = finalize_report(
            vec![QaCheckItem {
                id: "gfx-lint-1".into(),
                category: "gfx".into(),
                severity: QaSeverity::Issue,
                message: "Lint failed".into(),
                time_sec: Some(0.0),
                auto_fixed: false,
                ..Default::default()
            }],
            3,
            0,
            None,
        );
        assert!(!report_hard.passed);
        assert!(report_hard.score <= 65);

        // 2. Cancelled QA returns passed=false with qa-cancelled warning
        let proj = Project::new_default("qa_cancel", AspectPreset::Vertical9x16);
        let pid = proj.id.clone();
        let backend = TestBackendAdapter(QaMockBackend {
            engine: RwLock::new(ProjectEngine::new(proj)),
        });
        let cancel = CancellationToken::new();
        cancel.cancel();
        let report_cancelled = run_qa_pass(&backend, None, None, &pid, true, &cancel, None).await;
        assert!(!report_cancelled.passed);
        assert!(
            report_cancelled
                .checks
                .iter()
                .any(|c| c.id == "qa-cancelled" && c.severity == QaSeverity::Warning)
        );

        // 3. No collision-free band emits Warning (not no-op Fixed) and does not mutate
        let proj2 = Project::new_default("qa_blocked_bands", AspectPreset::Vertical9x16);
        let pid2 = proj2.id.clone();
        let mut engine2 = ProjectEngine::new(proj2);
        let meta = CommandMeta::default();
        for (idx, y) in [-0.30, -0.22, 0.0, 0.22, 0.30].into_iter().enumerate() {
            engine2
                .apply(
                    TimelineCommand::PlaceClip {
                        track_id: "t1".into(),
                        clip: Clip {
                            id: format!("cap-{idx}"),
                            label: format!("Cap {idx}"),
                            start_sec: 0.0,
                            duration_sec: 3.0,
                            source_in_sec: 0.0,
                            transform: Transform2D {
                                y,
                                ..Transform2D::default()
                            },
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
                        },
                    },
                    meta.clone(),
                )
                .unwrap();
        }
        engine2
            .apply(
                TimelineCommand::PlaceGfx {
                    track_id: "g1".into(),
                    clip_id: "gfx-blocked".into(),
                    label: "Badge".into(),
                    start_sec: 0.0,
                    duration_sec: 3.0,
                    gfx: GfxInstance {
                        asset_id: None,
                        props: json!({}),
                        inline_html: Some(
                            r#"<div class="clip" data-start="0" data-duration="3">Badge</div>"#
                                .to_string()
                                .into(),
                        ),
                        motion_assertions: Vec::new(),
                    },
                },
                meta,
            )
            .unwrap();
        let backend2 = TestBackendAdapter(QaMockBackend {
            engine: RwLock::new(engine2),
        });
        let report_blocked = run_qa_pass(
            &backend2,
            None,
            None,
            &pid2,
            true,
            &CancellationToken::new(),
            None,
        )
        .await;
        assert_eq!(report_blocked.auto_fixes_applied, 0);
        let blocked_check = report_blocked
            .checks
            .iter()
            .find(|c| c.id == "overlap-gfx-blocked")
            .expect("overlap-gfx-blocked check should exist");
        assert_eq!(blocked_check.severity, QaSeverity::Warning);
        assert!(!blocked_check.auto_fixed);
        assert!(
            blocked_check
                .message
                .contains("(no collision-free vertical band available)"),
            "expected no-band suffix when auto_fix=true, got: {}",
            blocked_check.message
        );

        let report_blocked_no_autofix = run_qa_pass(
            &backend2,
            None,
            None,
            &pid2,
            false,
            &CancellationToken::new(),
            None,
        )
        .await;
        assert_eq!(report_blocked_no_autofix.auto_fixes_applied, 0);
        let blocked_check_no_autofix = report_blocked_no_autofix
            .checks
            .iter()
            .find(|c| c.id == "overlap-gfx-blocked")
            .expect("overlap-gfx-blocked check should exist when auto_fix=false");
        assert_eq!(blocked_check_no_autofix.severity, QaSeverity::Warning);
        assert!(!blocked_check_no_autofix.auto_fixed);
        assert!(
            !blocked_check_no_autofix
                .message
                .contains("(no collision-free vertical band available)"),
            "did not expect no-band suffix when auto_fix=false, got: {}",
            blocked_check_no_autofix.message
        );
    }

    #[test]
    fn programmatic_qa_samples_settled_mid_scene_timestamps_not_early_entrance() {
        let mut proj = Project::new_default("prog_qa_samples", AspectPreset::Vertical9x16);
        let scenes = [
            (0.0, 3.5),
            (3.5, 4.5),
            (8.0, 4.5),
            (12.5, 4.5),
            (17.0, 4.0),
            (21.0, 3.0),
        ];
        let g1 = std::sync::Arc::make_mut(proj.tracks.iter_mut().find(|t| t.id == "g1").unwrap());
        for (i, (start, dur)) in scenes.into_iter().enumerate() {
            g1.clips.push(Clip {
                id: format!("gfx-s{:02}", i + 1),
                label: format!("Scene {}", i + 1),
                start_sec: start,
                duration_sec: dur,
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
        let samples = vision::compute_project_sample_timestamps(&proj, 0.0, 24.0);
        assert_eq!(samples.len(), 6);
        // Hook scene [0.0..3.5]: settled at 1.75s (well past 0.4s entrance stagger)
        assert!(samples[0] >= 1.0 && samples[0] <= 2.5, "got {}", samples[0]);
        // Mid scene [12.5..17.0] (index 3): settled mid-scene (~14.75s)
        assert!(
            samples[3] >= 13.5 && samples[3] <= 16.0,
            "got {}",
            samples[3]
        );
        // Final scene [21.0..24.0] (index 5): settled mid-scene (~22.5s)
        assert!(
            samples[5] >= 21.9 && samples[5] <= 23.4,
            "got {}",
            samples[5]
        );
    }

    #[tokio::test]
    async fn qa_runs_deterministic_cdp_dom_and_contrast_audit_without_openrouter_key() {
        let proj = Project::new_default("qa_cdp_det", AspectPreset::Vertical9x16);
        let pid = proj.id.clone();
        let mut engine = ProjectEngine::new(proj);
        let meta = CommandMeta::default();
        let bad_html = r##"
        <div class="clip" data-start="0" data-duration="4" style="position:fixed;inset:0;width:100vw;height:100vh;padding:8vh 6vw;">
          <div id="card" style="padding:16px;background:#1A0E0E;">
            <p id="dim-copy" style="font-size:18px;color:#2E1C1C;">Too dim to read</p>
          </div>
          <div id="clipped-box" style="margin-top:12px;width:70px;height:20px;overflow:hidden;white-space:nowrap;font-size:18px;color:#F7F5EF;">Clipped Headline Content</div>
        </div>"##;

        engine
            .apply(
                TimelineCommand::PlaceGfx {
                    track_id: "g1".into(),
                    clip_id: "g-bad-cdp".into(),
                    label: "Bad Contrast Scene".into(),
                    start_sec: 0.0,
                    duration_sec: 4.0,
                    gfx: GfxInstance {
                        asset_id: None,
                        props: json!({}),
                        inline_html: Some(bad_html.to_string().into()),
                        motion_assertions: Vec::new(),
                    },
                },
                meta,
            )
            .unwrap();

        let backend = TestBackendAdapter(QaMockBackend {
            engine: RwLock::new(engine),
        });
        let report = run_qa_pass(
            &backend,
            None,
            None,
            &pid,
            false,
            &CancellationToken::new(),
            None,
        )
        .await;

        let toolchain = solaris_media_engine::MediaToolchain::from_env();
        if toolchain.chromium_path.is_some() {
            assert!(
                !report.passed,
                "expected deterministic CDP audit failure: {report:?}"
            );
            let contrast_check = report
                .checks
                .iter()
                .find(|c| c.code.as_deref() == Some("contrast_aa_failure"))
                .expect("expected contrast_aa_failure check");
            assert_eq!(contrast_check.clip_id.as_deref(), Some("g-bad-cdp"));
            assert!(contrast_check.selector.is_some());
            assert!(contrast_check.fix_hint.is_some());
            assert!(contrast_check.suggested_color.is_some());
            assert!(contrast_check.measured_ratio.unwrap_or(99.0) < 4.5);
            assert!(
                report
                    .checks
                    .iter()
                    .any(|c| c.code.as_deref() == Some("clipped_text"))
            );
        } else {
            assert!(
                report
                    .checks
                    .iter()
                    .any(|c| c.id == "dom-audit-skipped" && c.severity == QaSeverity::Warning)
            );
        }
    }

    #[test]
    fn untouched_dom_audit_fixes_do_not_emit_duplicate_vision_unresolved_checks() {
        let mut checks = vec![QaCheckItem {
            id: "dom-audit-gfx-2-0".into(),
            category: "gfx".into(),
            severity: QaSeverity::Warning,
            message: "GFX 'Unmodified': static scene".into(),
            clip_id: Some("gfx-2".into()),
            ..Default::default()
        }];
        let prior_fixes = vec![
            VisionClipFix {
                clip_id: "gfx-2".into(),
                severity: "warning".into(),
                defect: "[sweep_static] static scene".into(),
                from_dom_audit: true,
                ..Default::default()
            },
            VisionClipFix {
                clip_id: "gfx-3".into(),
                severity: "warning".into(),
                defect: "Empty lower stage".into(),
                from_dom_audit: false,
                ..Default::default()
            },
        ];
        let mut round_set = HashSet::new();
        round_set.insert("gfx-1".to_string());

        let merged = merge_post_repair_checks(
            &mut checks,
            prior_fixes,
            &round_set,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        assert_eq!(merged.len(), 2);
        assert_eq!(checks.len(), 2);
        assert!(checks.iter().any(|c| c.id == "dom-audit-gfx-2-0"));
        assert!(
            checks
                .iter()
                .filter(|c| c.id.starts_with("vision-unresolved-"))
                .all(|c| c.clip_id.as_deref() == Some("gfx-3")),
            "DOM audit findings must remain under dom-audit-* without duplicate vision-unresolved-*"
        );
    }

    #[test]
    fn qa_enforces_80_score_contract_while_capping_warning_deductions() {
        let warnings: Vec<QaCheckItem> = (0..13)
            .map(|i| QaCheckItem {
                id: format!("warn-{i}"),
                category: "gfx".into(),
                severity: QaSeverity::Warning,
                message: format!("Polish warning {i}"),
                ..Default::default()
            })
            .collect();
        let report_75 = finalize_report(warnings, 6, 0, Some("Polish needed".into()));
        assert!(
            !report_75.passed,
            "score 75 (< 80) must NOT pass the >= 80 QA contract"
        );
        assert_eq!(
            report_75.score, 75,
            "warning deductions should cap at 25 points"
        );

        let four_warnings: Vec<QaCheckItem> = (0..4)
            .map(|i| QaCheckItem {
                id: format!("warn-ok-{i}"),
                category: "gfx".into(),
                severity: QaSeverity::Warning,
                message: format!("Minor warning {i}"),
                ..Default::default()
            })
            .collect();
        let report_80 = finalize_report(four_warnings, 6, 0, Some("Release ready".into()));
        assert!(report_80.passed, "score 80 with 0 issues must pass");
        assert_eq!(report_80.score, 80);
    }

    #[tokio::test]
    async fn qa_checks_t2_captions_and_t2_gfx_safe_zones_lint_and_overlap() {
        let proj = Project::new_default("qa_t2_checks", AspectPreset::Vertical9x16);
        let pid = proj.id.clone();
        let mut engine = ProjectEngine::new(proj);
        let meta = CommandMeta::default();

        // Out-of-bounds caption on T2 (y = -0.45 -> clamped to -0.32)
        engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "t2".into(),
                    clip: Clip {
                        id: "t2-cap".into(),
                        label: "T2 Cap".into(),
                        start_sec: 0.0,
                        duration_sec: 3.0,
                        source_in_sec: 0.0,
                        transform: Transform2D {
                            y: -0.45,
                            ..Transform2D::default()
                        },
                        audio: AudioSettings::default(),
                        payload: ClipKind::Caption {
                            caption: CaptionBlock {
                                words: std::sync::Arc::new(vec![CaptionWord {
                                    text: "Title".into(),
                                    start_sec: 0.0,
                                    end_sec: 2.0,
                                }]),
                                preset: CaptionPreset::Minimal,
                                font_family: "Sora".into(),
                                highlight_color: "#F7B733".into(),
                            },
                        },
                        transition_in: None,
                        playback_rate: None,
                        speed_ramp: None,
                    },
                },
                meta.clone(),
            )
            .unwrap();

        // Floating G1 GFX colliding with clamped T2 caption (y = -0.30 -> moved to +0.22)
        engine
            .apply(
                TimelineCommand::PlaceGfx {
                    track_id: "g1".into(),
                    clip_id: "g1-card".into(),
                    label: "G1 Card".into(),
                    start_sec: 0.0,
                    duration_sec: 3.0,
                    gfx: GfxInstance {
                        asset_id: None,
                        props: json!({}),
                        inline_html: Some(
                            r#"<div class="clip" data-start="0" data-duration="3" style="color:var(--brand-ink);">Card</div>"#
                                .to_string().into(),
                        ),
                        motion_assertions: Vec::new(),
                    },
                },
                meta.clone(),
            )
            .unwrap();
        engine
            .apply(
                TimelineCommand::UpdateClipTransform {
                    track_id: "g1".into(),
                    clip_id: "g1-card".into(),
                    transform: Transform2D {
                        y: -0.30,
                        ..Transform2D::default()
                    },
                },
                meta.clone(),
            )
            .unwrap();

        // T2 GFX title with unsafe <script src> and out-of-bounds y = 0.45 -> clamped to 0.32 + lint error caught
        engine
            .apply(
                TimelineCommand::PlaceGfx {
                    track_id: "t2".into(),
                    clip_id: "t2-bad-gfx".into(),
                    label: "T2 Bad GFX".into(),
                    start_sec: 4.0,
                    duration_sec: 3.0,
                    gfx: GfxInstance {
                        asset_id: None,
                        props: json!({}),
                        inline_html: Some(
                            r#"<script src="https://evil.test/x.js"></script>"#.to_string().into(),
                        ),
                        motion_assertions: Vec::new(),
                    },
                },
                meta.clone(),
            )
            .unwrap();
        engine
            .apply(
                TimelineCommand::UpdateClipTransform {
                    track_id: "t2".into(),
                    clip_id: "t2-bad-gfx".into(),
                    transform: Transform2D {
                        y: 0.45,
                        ..Transform2D::default()
                    },
                },
                meta,
            )
            .unwrap();

        let backend = TestBackendAdapter(QaMockBackend {
            engine: RwLock::new(engine),
        });
        let report = run_qa_pass(
            &backend,
            None,
            None,
            &pid,
            true,
            &CancellationToken::new(),
            None,
        )
        .await;

        assert!(report.auto_fixes_applied >= 3);
        assert!(
            report
                .checks
                .iter()
                .any(|c| c.id == "gfx-lint-t2-bad-gfx" && c.severity == QaSeverity::Issue),
            "T2 GFX lint failure must be caught"
        );
        assert!(
            report
                .checks
                .iter()
                .any(|c| c.id == "overlap-g1-card" && c.auto_fixed),
            "G1 overlay overlapping T2 caption must auto-offset"
        );

        let guard = backend.engine.read().await;
        let p = guard.project();
        let t2 = p.tracks.iter().find(|t| t.id == "t2").unwrap();
        let t2_cap = t2.clips.iter().find(|c| c.id == "t2-cap").unwrap();
        let t2_gfx = t2.clips.iter().find(|c| c.id == "t2-bad-gfx").unwrap();
        let g1_card = p
            .tracks
            .iter()
            .find(|t| t.id == "g1")
            .unwrap()
            .clips
            .iter()
            .find(|c| c.id == "g1-card")
            .unwrap();
        assert!((t2_cap.transform.y - -0.32).abs() < 1e-6);
        assert!((t2_gfx.transform.y - 0.32).abs() < 1e-6);
        assert!((g1_card.transform.y - 0.22).abs() < 1e-6);
    }

    #[test]
    fn merge_post_repair_checks_preserves_unrelated_vision_issues_and_non_gfx_categories() {
        let mut checks = vec![
            QaCheckItem {
                id: "vision-issue-0".into(),
                category: "visual".into(),
                severity: QaSeverity::Issue,
                message: "Targeted clip fixed".into(),
                clip_id: Some("gfx-1".into()),
                ..Default::default()
            },
            QaCheckItem {
                id: "vision-issue-1".into(),
                category: "visual".into(),
                severity: QaSeverity::Issue,
                message: "Untouched clip still broken".into(),
                clip_id: Some("gfx-2".into()),
                ..Default::default()
            },
            QaCheckItem {
                id: "vision-issue-2".into(),
                category: "captions".into(),
                severity: QaSeverity::Issue,
                message: "Duplicate T1 pill over burned-in subtitles".into(),
                clip_id: None,
                code: Some("vision_role_caps".into()),
                ..Default::default()
            },
            QaCheckItem {
                id: "vision-warn-0".into(),
                category: "color".into(),
                severity: QaSeverity::Warning,
                message: "Slightly washed skin tones".into(),
                clip_id: None,
                ..Default::default()
            },
            QaCheckItem {
                id: "vision-warn-1".into(),
                category: "timeline".into(),
                severity: QaSeverity::Warning,
                message: "Abrupt cut at 4.0s".into(),
                clip_id: None,
                ..Default::default()
            },
        ];

        let mut round_set = HashSet::new();
        round_set.insert("gfx-1".to_string());

        let prior_fixes = vec![VisionClipFix {
            clip_id: "gfx-2".into(),
            severity: "issue".into(),
            defect: "Untouched clip still broken".into(),
            ..Default::default()
        }];

        let _merged = merge_post_repair_checks(
            &mut checks,
            prior_fixes,
            &round_set,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );

        assert!(
            !checks.iter().any(|c| c.clip_id.as_deref() == Some("gfx-1")),
            "repaired clip check must be replaced"
        );
        assert!(
            checks
                .iter()
                .any(|c| c.id == "vision-issue-1" && c.clip_id.as_deref() == Some("gfx-2")),
            "unrelated clip vision-issue-* must be preserved"
        );
        assert!(
            !checks
                .iter()
                .any(|c| c.id.starts_with("vision-unresolved-")),
            "already-preserved vision-issue-1 for gfx-2 must not be double-counted as vision-unresolved-*"
        );
        assert!(
            checks
                .iter()
                .any(|c| c.id == "vision-issue-2" && c.category == "captions"),
            "captions vision issue must be preserved"
        );
        assert!(
            checks
                .iter()
                .any(|c| c.id == "vision-warn-0" && c.category == "color"),
            "color vision warning must be preserved"
        );
        assert!(
            checks
                .iter()
                .any(|c| c.id == "vision-warn-1" && c.category == "timeline"),
            "timeline vision warning must be preserved"
        );
    }

    #[test]
    fn check_gfx_lint_flags_unresolved_template_placeholders_in_visible_html() {
        let mut proj = Project::new_default("unresolved_props_test", AspectPreset::Vertical9x16);
        let asset = SavedCodeAsset {
            id: "tmpl-1".into(),
            name: "Template".into(),
            category: "titles".into(),
            tags: vec![],
            props_schema: json!({}),
            default_props: json!({ "eyebrow": "READY" }),
            html_source: r#"<div class="clip" data-start="0" data-duration="2" style="color:var(--brand-ink);"><span>{{eyebrow}}</span><span>{{headline}}</span></div><script>const x = {{a: 1}};</script>"#.into(),
            default_duration_sec: 2.0,
            created_at: Utc::now(),
        };
        let g1 = std::sync::Arc::make_mut(proj.tracks.iter_mut().find(|t| t.id == "g1").unwrap());
        g1.clips.push(Clip {
            id: "g1-missing".into(),
            label: "Missing Headline".into(),
            start_sec: 0.0,
            duration_sec: 2.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: Some("tmpl-1".into()),
                    props: json!({}),
                    inline_html: None,
                    motion_assertions: Vec::new(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });
        g1.clips.push(Clip {
            id: "g1-complete".into(),
            label: "Complete".into(),
            start_sec: 2.0,
            duration_sec: 2.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: Some("tmpl-1".into()),
                    props: json!({ "headline": "SHIPPED" }),
                    inline_html: None,
                    motion_assertions: Vec::new(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });

        let mut checks = Vec::new();
        checks::check_gfx_lint(&proj, &[asset], &mut checks);
        let issue = checks
            .iter()
            .find(|c| c.id == "gfx-unresolved-props-g1-missing")
            .expect("expected unresolved placeholder issue on g1-missing");
        assert_eq!(issue.severity, QaSeverity::Issue);
        assert_eq!(issue.clip_id.as_deref(), Some("g1-missing"));
        assert!(issue.message.contains("{{headline}}"));
        assert!(
            !checks
                .iter()
                .any(|c| c.id == "gfx-unresolved-props-g1-complete"),
            "fully resolved props and JS object literal {{a: 1}} must not be flagged"
        );
    }

    #[test]
    fn merge_post_repair_checks_reconciles_pass0_and_pass1_frame_counts() {
        let mut checks = vec![
            QaCheckItem {
                id: "visual-frame-capture".into(),
                category: "visual".into(),
                severity: QaSeverity::Pass,
                message: "Captured and inspected 7 playback frame(s) across timeline scenes."
                    .into(),
                ..Default::default()
            },
            QaCheckItem {
                id: "vision-issue-0".into(),
                category: "visual".into(),
                severity: QaSeverity::Issue,
                message: "Clipped pill".into(),
                clip_id: Some("gfx-1".into()),
                ..Default::default()
            },
        ];
        let mut round_set = HashSet::new();
        round_set.insert("gfx-1".to_string());

        let verify_checks = vec![QaCheckItem {
            id: "visual-frame-reverify".into(),
            category: "visual".into(),
            severity: QaSeverity::Pass,
            message: "Re-verified 3 repaired clip frame(s).".into(),
            ..Default::default()
        }];

        merge_post_repair_checks(
            &mut checks,
            Vec::new(),
            &round_set,
            verify_checks,
            Vec::new(),
            Vec::new(),
        );

        assert!(!checks.iter().any(|c| c.id == "visual-frame-reverify"));
        let capture = checks
            .iter()
            .find(|c| c.id == "visual-frame-capture")
            .expect("visual-frame-capture check must remain");
        assert_eq!(
            capture.message,
            "Captured 7 timeline frame(s) in initial audit and re-verified 3 repaired clip frame(s)."
        );

        // Second repair pass accumulates re-verified count cleanly
        let verify_checks_pass2 = vec![QaCheckItem {
            id: "visual-frame-reverify".into(),
            category: "visual".into(),
            severity: QaSeverity::Pass,
            message: "Re-verified 2 repaired clip frame(s).".into(),
            ..Default::default()
        }];
        merge_post_repair_checks(
            &mut checks,
            Vec::new(),
            &round_set,
            verify_checks_pass2,
            Vec::new(),
            Vec::new(),
        );
        let capture_after = checks
            .iter()
            .find(|c| c.id == "visual-frame-capture")
            .unwrap();
        assert_eq!(
            capture_after.message,
            "Captured 7 timeline frame(s) in initial audit and re-verified 5 repaired clip frame(s)."
        );
    }

    #[tokio::test]
    async fn inspect_playback_frames_uses_batch_capture_and_preserves_error_isolation() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct VisionBatchBackend {
            inner: TestBackendAdapter<QaMockBackend>,
            single_calls: AtomicUsize,
            batch_calls: AtomicUsize,
            cursor_pulses: AtomicUsize,
            playhead_seeks: AtomicUsize,
        }

        impl TestBackendDelegate for VisionBatchBackend {
            fn inner(&self) -> &dyn SolarisBackend {
                &self.inner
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
                _pid: &str,
                timestamps_sec: Vec<f64>,
            ) -> BoxFuture<'_, Result<Vec<Result<CapturedFrame, AgentError>>, AgentError>>
            {
                self.batch_calls.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    let mut out = Vec::with_capacity(timestamps_sec.len());
                    for (idx, ts) in timestamps_sec.into_iter().enumerate() {
                        if idx == 1 {
                            out.push(Err(AgentError::ToolError("simulated frame failure".into())));
                        } else {
                            out.push(Ok(CapturedFrame {
                                time_sec: ts,
                                width: 1080,
                                height: 1920,
                                png_base64: "iVBORw0KGgo=".to_string(),
                                note: "mock batch frame".to_string(),
                            }));
                        }
                    }
                    Ok(out)
                })
            }

            fn emit_cursor_pulse(
                &self,
                pid: &str,
                aid: &str,
                role: AgentRole,
                anchor: &str,
                label: &str,
            ) -> BoxFuture<'_, Result<(), AgentError>> {
                self.cursor_pulses.fetch_add(1, Ordering::SeqCst);
                self.inner.emit_cursor_pulse(pid, aid, role, anchor, label)
            }

            fn emit_playhead_seek(
                &self,
                pid: &str,
                t: f64,
                aid: &str,
                role: AgentRole,
            ) -> BoxFuture<'_, Result<(), AgentError>> {
                self.playhead_seeks.fetch_add(1, Ordering::SeqCst);
                self.inner.emit_playhead_seek(pid, t, aid, role)
            }
        }

        let proj = Project::new_default("vision_batch_qa", AspectPreset::Vertical9x16);
        let mut engine = ProjectEngine::new(proj);
        for (idx, start) in [0.0, 2.5, 5.0, 7.5].iter().enumerate() {
            engine
                .apply(
                    TimelineCommand::PlaceGfx {
                        track_id: "g1".into(),
                        clip_id: format!("g1-scene-{idx}"),
                        label: format!("Scene {idx}"),
                        start_sec: *start,
                        duration_sec: 2.5,
                        gfx: GfxInstance {
                            asset_id: None,
                            props: serde_json::json!({}),
                            inline_html: Some(std::sync::Arc::new(format!(
                                r#"<div class="clip">Scene {idx}</div>"#
                            ))),
                            motion_assertions: Vec::new(),
                        },
                    },
                    CommandMeta::default(),
                )
                .unwrap();
        }
        let proj_snapshot = engine.project().clone();
        let backend = TestBackendAdapter(VisionBatchBackend {
            inner: TestBackendAdapter(QaMockBackend {
                engine: RwLock::new(engine),
            }),
            single_calls: AtomicUsize::new(0),
            batch_calls: AtomicUsize::new(0),
            cursor_pulses: AtomicUsize::new(0),
            playhead_seeks: AtomicUsize::new(0),
        });
        let cancel = CancellationToken::new();
        let mut checks = Vec::new();

        let inspection = super::vision::inspect_playback_frames(
            &backend,
            None,
            None,
            false,
            &proj_snapshot,
            None,
            &cancel,
            &mut checks,
        )
        .await;

        assert_eq!(
            backend.single_calls.load(Ordering::SeqCst),
            0,
            "inspect_playback_frames must not call single-frame capture_preview_frame"
        );
        assert_eq!(
            backend.batch_calls.load(Ordering::SeqCst),
            1,
            "inspect_playback_frames must call capture_preview_frames exactly once"
        );
        let pulses = backend.cursor_pulses.load(Ordering::SeqCst);
        let seeks = backend.playhead_seeks.load(Ordering::SeqCst);
        assert!(
            pulses >= 3,
            "expected multiple sample timestamps, got {pulses}"
        );
        assert_eq!(pulses, seeks);
        assert_eq!(
            inspection.frames_inspected,
            pulses - 1,
            "one simulated Err slot must be filtered out while remaining Ok frames succeed"
        );
    }

    struct CountingQaBackend {
        inner: TestBackendAdapter<QaMockBackend>,
        apply_op_calls: std::sync::atomic::AtomicUsize,
        lock_acquires: std::sync::atomic::AtomicUsize,
        lock_releases: std::sync::atomic::AtomicUsize,
        get_project_calls: std::sync::atomic::AtomicUsize,
        max_batch_len: std::sync::atomic::AtomicUsize,
    }

    impl CountingQaBackend {
        fn new(engine: ProjectEngine) -> Self {
            Self {
                inner: TestBackendAdapter(QaMockBackend {
                    engine: RwLock::new(engine),
                }),
                apply_op_calls: std::sync::atomic::AtomicUsize::new(0),
                lock_acquires: std::sync::atomic::AtomicUsize::new(0),
                lock_releases: std::sync::atomic::AtomicUsize::new(0),
                get_project_calls: std::sync::atomic::AtomicUsize::new(0),
                max_batch_len: std::sync::atomic::AtomicUsize::new(0),
            }
        }
    }

    impl TestBackendDelegate for CountingQaBackend {
        fn inner(&self) -> &dyn SolarisBackend {
            &self.inner
        }

        fn get_project(&self, id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
            self.get_project_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.get_project(id)
        }

        fn apply_op(
            &self,
            id: &str,
            cmd: TimelineCommand,
            meta: CommandMeta,
        ) -> BoxFuture<'_, Result<(OpResult, Project), AgentError>> {
            self.apply_op_calls.fetch_add(1, Ordering::SeqCst);
            if let TimelineCommand::Batch { ref commands, .. } = cmd {
                self.max_batch_len
                    .fetch_max(commands.len(), Ordering::SeqCst);
            }
            self.inner.apply_op(id, cmd, meta)
        }

        fn acquire_track_lock(
            &self,
            pid: &str,
            tid: &str,
            aid: &str,
            role: AgentRole,
        ) -> BoxFuture<'_, Result<(), AgentError>> {
            self.lock_acquires.fetch_add(1, Ordering::SeqCst);
            self.inner.acquire_track_lock(pid, tid, aid, role)
        }

        fn release_track_lock(
            &self,
            pid: &str,
            tid: &str,
            aid: &str,
        ) -> BoxFuture<'_, Result<(), AgentError>> {
            self.lock_releases.fetch_add(1, Ordering::SeqCst);
            self.inner.release_track_lock(pid, tid, aid)
        }
    }

    fn build_qa_autofix_fixture(
        caption_count: usize,
        gfx_count: usize,
        dialogue_count: usize,
        music_count: usize,
    ) -> (ProjectEngine, String) {
        let mut proj = Project::new_default("qa_batch_fixture", AspectPreset::Vertical9x16);
        let pid = proj.id.clone();
        proj.media_pool.push(MediaAsset {
            id: "m_voice".to_string(),
            name: "voice.wav".to_string(),
            kind: MediaKind::Audio,
            role_hint: "voiceover".to_string(),
            path: "/tmp/voice.wav".to_string(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                analyzed: true,
                duration_sec: 120.0,
                has_audio: true,
                integrated_lufs: Some(-21.0),
                ..MediaIntelligenceManifest::default()
            }),
        });
        proj.media_pool.push(MediaAsset {
            id: "m_music".to_string(),
            name: "music.wav".to_string(),
            kind: MediaKind::Audio,
            role_hint: "music".to_string(),
            path: "/tmp/music.wav".to_string(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                analyzed: true,
                duration_sec: 120.0,
                has_audio: true,
                ..MediaIntelligenceManifest::default()
            }),
        });

        let mut engine = ProjectEngine::new(proj);
        let meta = CommandMeta::default();

        for i in 0..dialogue_count {
            engine
                .apply(
                    TimelineCommand::PlaceClip {
                        track_id: "a1".into(),
                        clip: Clip {
                            id: format!("c_a1_{i}"),
                            label: format!("Voice {i}"),
                            start_sec: (i as f64) * 2.0,
                            duration_sec: 2.0,
                            source_in_sec: 0.0,
                            transform: Transform2D::default(),
                            audio: AudioSettings::default(),
                            payload: ClipKind::Media {
                                media_id: "m_voice".into(),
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

        for i in 0..music_count {
            engine
                .apply(
                    TimelineCommand::PlaceClip {
                        track_id: "a2".into(),
                        clip: Clip {
                            id: format!("c_a2_{i}"),
                            label: format!("Music {i}"),
                            start_sec: (i as f64) * 5.0,
                            duration_sec: 5.0,
                            source_in_sec: 0.0,
                            transform: Transform2D::default(),
                            audio: AudioSettings::default(),
                            payload: ClipKind::Media {
                                media_id: "m_music".into(),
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

        for i in 0..caption_count {
            let start = (i as f64) * 1.0;
            engine
                .apply(
                    TimelineCommand::PlaceClip {
                        track_id: "t1".into(),
                        clip: Clip {
                            id: format!("c_cap_{i}"),
                            label: format!("Cap {i}"),
                            start_sec: start,
                            duration_sec: 1.0,
                            source_in_sec: 0.0,
                            transform: Transform2D {
                                y: 0.45,
                                ..Transform2D::default()
                            },
                            audio: AudioSettings::default(),
                            payload: ClipKind::Caption {
                                caption: CaptionBlock {
                                    words: std::sync::Arc::new(vec![CaptionWord {
                                        text: "HI".into(),
                                        start_sec: start,
                                        end_sec: start + 0.8,
                                    }]),
                                    preset: CaptionPreset::Minimal,
                                    font_family: "Sora".into(),
                                    highlight_color: "#F05A00".into(),
                                },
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

        for i in 0..gfx_count {
            let start = (i as f64) * 1.0;
            let clip_id = format!("c_gfx_{i}");
            engine
                .apply(
                    TimelineCommand::PlaceGfx {
                        track_id: "g1".into(),
                        clip_id: clip_id.clone(),
                        label: format!("GFX {i}"),
                        start_sec: start,
                        duration_sec: 1.0,
                        gfx: GfxInstance {
                            asset_id: None,
                            props: json!({}),
                            inline_html: Some(
                                r#"<div class="clip" data-start="0" data-duration="1" style="color:var(--brand-ink);">Badge</div>"#
                                    .to_string().into(),
                            ),
                            motion_assertions: Vec::new(),
                        },
                    },
                    meta.clone(),
                )
                .unwrap();
            engine
                .apply(
                    TimelineCommand::UpdateClipTransform {
                        track_id: "g1".into(),
                        clip_id,
                        transform: Transform2D {
                            y: 0.45,
                            ..Transform2D::default()
                        },
                    },
                    meta.clone(),
                )
                .unwrap();
        }

        // Reset undo history so we measure only undo entries created by run_qa_pass.
        let clean_engine = ProjectEngine::new(engine.project().clone());
        (clean_engine, pid)
    }

    fn count_undo_depth(engine: &mut ProjectEngine) -> usize {
        let mut depth = 0;
        while engine.can_undo() {
            engine.undo().unwrap();
            depth += 1;
        }
        depth
    }

    #[tokio::test]
    async fn qa_batches_audio_and_safe_zone_auto_fixes_into_at_most_three_ops() {
        // 30 out-of-bounds captions + 10 out-of-bounds/overlapping GFX + 10 unnormalized audio/music
        let (engine, pid) = build_qa_autofix_fixture(30, 10, 5, 5);
        let backend = TestBackendAdapter(CountingQaBackend::new(engine));
        let ops_counter = AtomicU32::new(0);

        let report = run_qa_pass(
            &backend,
            None,
            None,
            &pid,
            true,
            &CancellationToken::new(),
            Some(&ops_counter),
        )
        .await;

        let apply_calls = backend.apply_op_calls.load(Ordering::SeqCst);
        let get_calls = backend.get_project_calls.load(Ordering::SeqCst);
        assert!(
            apply_calls <= 3,
            "expected at most 3 batched apply_op calls (audio, safe-zone pass 1, overlap pass 2), got {apply_calls}"
        );
        assert_eq!(apply_calls, 3);
        assert_eq!(ops_counter.load(Ordering::SeqCst), 3);
        assert_eq!(
            get_calls, 1,
            "expected only the initial get_project call without redundant refreshes"
        );
        // 30 caption clamps + 10 GFX clamps + 10 GFX overlap offsets + 5 LUFS + 5 ducking = 60
        assert_eq!(report.auto_fixes_applied, 60);

        let mut guard = backend.inner.engine.write().await;
        assert_eq!(guard.track_locks(), &HashMap::new());
        {
            let p = guard.project();
            let a1 = p.tracks.iter().find(|t| t.id == "a1").unwrap();
            assert!(a1.clips.iter().all(|c| (c.audio.gain_db - 7.0).abs() < 0.1));
            let a2 = p.tracks.iter().find(|t| t.id == "a2").unwrap();
            assert!(a2.clips.iter().all(|c| c.audio.ducking_enabled));
            let t1 = p.tracks.iter().find(|t| t.id == "t1").unwrap();
            assert!(t1.clips.iter().all(|c| (c.transform.y - 0.32).abs() < 1e-6));
            let g1 = p.tracks.iter().find(|t| t.id == "g1").unwrap();
            assert!(
                g1.clips
                    .iter()
                    .all(|c| (c.transform.y - (-0.22)).abs() < 1e-6)
            );
        }

        let undo_depth = count_undo_depth(&mut guard);
        assert!(
            undo_depth <= 3,
            "expected undo stack depth <= 3, got {undo_depth}"
        );
        assert_eq!(undo_depth, 3);
    }

    #[tokio::test]
    async fn qa_batch_helper_chunks_over_max_batch_commands_and_fixes_all_clips() {
        let clip_count = MAX_BATCH_COMMANDS + 44; // 300 > 256
        let (engine, pid) = build_qa_autofix_fixture(clip_count, 0, 0, 0);
        let backend = TestBackendAdapter(CountingQaBackend::new(engine));

        let report = run_qa_pass(
            &backend,
            None,
            None,
            &pid,
            true,
            &CancellationToken::new(),
            None,
        )
        .await;

        assert_eq!(report.auto_fixes_applied as usize, clip_count);
        assert_eq!(backend.apply_op_calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            backend.max_batch_len.load(Ordering::SeqCst),
            MAX_BATCH_COMMANDS
        );

        let guard = backend.inner.engine.read().await;
        let t1 = guard
            .project()
            .tracks
            .iter()
            .find(|t| t.id == "t1")
            .unwrap();
        assert_eq!(t1.clips.len(), clip_count);
        assert!(t1.clips.iter().all(|c| (c.transform.y - 0.32).abs() < 1e-6));
    }

    #[tokio::test]
    async fn qa_batch_falls_back_per_track_when_one_track_is_locked() {
        let (mut engine, pid) = build_qa_autofix_fixture(0, 0, 5, 5);
        engine
            .acquire_track_lock("a2", "other-agent", AgentRole::Director)
            .unwrap();
        let backend = TestBackendAdapter(CountingQaBackend::new(engine));

        let report = run_qa_pass(
            &backend,
            None,
            None,
            &pid,
            true,
            &CancellationToken::new(),
            None,
        )
        .await;

        assert_eq!(report.auto_fixes_applied, 5);
        // Only the fallback batch for unlocked a1 should reach apply_op
        assert_eq!(backend.apply_op_calls.load(Ordering::SeqCst), 1);

        let a1_checks: Vec<_> = report
            .checks
            .iter()
            .filter(|c| c.id.starts_with("lufs-c_a1_"))
            .collect();
        assert_eq!(a1_checks.len(), 5);
        assert!(
            a1_checks
                .iter()
                .all(|c| c.severity == QaSeverity::Fixed && c.auto_fixed)
        );

        let a2_checks: Vec<_> = report
            .checks
            .iter()
            .filter(|c| c.id.starts_with("ducking-c_a2_"))
            .collect();
        assert_eq!(a2_checks.len(), 5);
        assert!(
            a2_checks
                .iter()
                .all(|c| c.severity == QaSeverity::Warning && !c.auto_fixed)
        );

        let guard = backend.inner.engine.read().await;
        let p = guard.project();
        let a1 = p.tracks.iter().find(|t| t.id == "a1").unwrap();
        assert!(a1.clips.iter().all(|c| (c.audio.gain_db - 7.0).abs() < 0.1));
        let a2 = p.tracks.iter().find(|t| t.id == "a2").unwrap();
        assert!(a2.clips.iter().all(|c| !c.audio.ducking_enabled));
        // a2 lock must remain with other-agent, while a1 lock is released
        assert_eq!(guard.track_locks().len(), 1);
        assert_eq!(
            guard.track_locks().get("a2").unwrap().holder_agent_id,
            "other-agent"
        );
    }

    #[tokio::test]
    async fn qa_batch_helper_skips_empty_cancelled_and_auto_fix_false() {
        let (engine, pid) = build_qa_autofix_fixture(5, 2, 2, 2);
        let backend = TestBackendAdapter(CountingQaBackend::new(engine));

        // 1. auto_fix = false must not call apply_op
        let report = run_qa_pass(
            &backend,
            None,
            None,
            &pid,
            false,
            &CancellationToken::new(),
            None,
        )
        .await;
        assert_eq!(report.auto_fixes_applied, 0);
        assert_eq!(backend.apply_op_calls.load(Ordering::SeqCst), 0);

        // 2. Empty batch must not call apply_op
        let empty_res = apply_locked_batch_commands(
            &backend,
            &pid,
            &[],
            "empty",
            "empty",
            &CancellationToken::new(),
            None,
        )
        .await;
        assert!(empty_res.committed.is_empty());
        assert!(empty_res.updated_project.is_none());
        assert_eq!(backend.apply_op_calls.load(Ordering::SeqCst), 0);

        // 3. Cancelled token must not call apply_op
        let cancel = CancellationToken::new();
        cancel.cancel();
        let cancelled_res = apply_locked_batch_commands(
            &backend,
            &pid,
            &[BatchTrackCommand {
                track_id: "t1".into(),
                command: TimelineCommand::UpdateClipTransform {
                    track_id: "t1".into(),
                    clip_id: "c_cap_0".into(),
                    transform: Transform2D::default(),
                },
            }],
            "cancelled",
            "cancelled",
            &cancel,
            None,
        )
        .await;
        assert_eq!(cancelled_res.committed, vec![false]);
        assert!(cancelled_res.updated_project.is_none());
        assert_eq!(backend.apply_op_calls.load(Ordering::SeqCst), 0);
    }

    fn build_two_clip_gfx_engine() -> (ProjectEngine, String) {
        let proj = Project::new_default("qa_concurrent_gfx", AspectPreset::Vertical9x16);
        let pid = proj.id.clone();
        let mut engine = ProjectEngine::new(proj);
        let meta = CommandMeta::default();
        for (idx, (clip_id, start_sec)) in [("g1-c1", 0.0), ("g1-c2", 3.0)].into_iter().enumerate()
        {
            engine
                .apply(
                    TimelineCommand::PlaceGfx {
                        track_id: "g1".into(),
                        clip_id: clip_id.into(),
                        label: format!("Scene {}", idx + 1),
                        start_sec,
                        duration_sec: 3.0,
                        gfx: GfxInstance {
                            asset_id: None,
                            props: json!({}),
                            inline_html: Some(
                                format!(
                                    r#"<div class="clip" data-start="0" data-duration="3" style="position:fixed;inset:0;width:100vw;height:100vh;"><p id="copy">Scene {}</p></div>"#,
                                    idx + 1
                                )
                                .into(),
                            ),
                            motion_assertions: Vec::new(),
                        },
                    },
                    meta.clone(),
                )
                .unwrap();
        }
        let clean = ProjectEngine::new(engine.project().clone());
        (clean, pid)
    }

    struct ConcurrentQaMockBackend {
        inner: TestBackendAdapter<QaMockBackend>,
        capture_delay: std::time::Duration,
        font_delay: std::time::Duration,
        cancel_on_load_fonts: Option<CancellationToken>,
        load_brand_fonts_calls: std::sync::atomic::AtomicUsize,
        capture_batch_calls: std::sync::atomic::AtomicUsize,
        in_flight: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        max_in_flight: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    impl ConcurrentQaMockBackend {
        fn new(engine: ProjectEngine) -> Self {
            Self {
                inner: TestBackendAdapter(QaMockBackend {
                    engine: RwLock::new(engine),
                }),
                capture_delay: std::time::Duration::ZERO,
                font_delay: std::time::Duration::ZERO,
                cancel_on_load_fonts: None,
                load_brand_fonts_calls: std::sync::atomic::AtomicUsize::new(0),
                capture_batch_calls: std::sync::atomic::AtomicUsize::new(0),
                in_flight: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                max_in_flight: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            }
        }
    }

    impl TestBackendDelegate for ConcurrentQaMockBackend {
        fn inner(&self) -> &dyn SolarisBackend {
            &self.inner
        }

        fn undo(&self, _pid: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
            Box::pin(async {
                let mut g = self.inner.engine.write().await;
                let _ = g.undo();
                Ok(g.project().clone())
            })
        }

        fn load_brand_fonts(
            &self,
            _bid: &str,
        ) -> BoxFuture<'_, Result<Vec<solaris_media_engine::BrandFontData>, AgentError>> {
            self.load_brand_fonts_calls.fetch_add(1, Ordering::SeqCst);
            let delay = self.font_delay;
            let cancel_token = self.cancel_on_load_fonts.clone();
            Box::pin(async move {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                if let Some(tok) = cancel_token {
                    tok.cancel();
                }
                Ok(Vec::new())
            })
        }

        fn capture_preview_frames(
            &self,
            _pid: &str,
            timestamps_sec: Vec<f64>,
        ) -> BoxFuture<'_, Result<Vec<Result<CapturedFrame, AgentError>>, AgentError>> {
            self.capture_batch_calls.fetch_add(1, Ordering::SeqCst);
            let delay = self.capture_delay;
            let in_flight = std::sync::Arc::clone(&self.in_flight);
            let max_in_flight = std::sync::Arc::clone(&self.max_in_flight);
            Box::pin(async move {
                let active = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                max_in_flight.fetch_max(active, Ordering::SeqCst);
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                in_flight.fetch_sub(1, Ordering::SeqCst);
                Ok(timestamps_sec
                    .into_iter()
                    .map(|ts| {
                        Ok(CapturedFrame {
                            time_sec: ts,
                            width: 1080,
                            height: 1920,
                            png_base64: "iVBORw0KGgo=".to_string(),
                            note: "mock concurrent frame".to_string(),
                        })
                    })
                    .collect())
            })
        }
    }

    fn make_dom_audit(
        clip_id: &str,
        clip_label: &str,
        clip_start_sec: f64,
        code: &str,
        severity: QaSeverity,
        message: &str,
    ) -> solaris_media_engine::ClipGfxDomAudit {
        solaris_media_engine::ClipGfxDomAudit {
            clip_id: clip_id.to_string(),
            clip_label: clip_label.to_string(),
            clip_start_sec,
            report: solaris_media_engine::GfxDomAuditReport {
                sample_times_sec: vec![1.0],
                findings: vec![solaris_media_engine::GfxDomAuditFinding {
                    code: code.to_string(),
                    severity,
                    timestamp_sec: 1.0,
                    selector: "#copy".to_string(),
                    message: message.to_string(),
                    fix_hint: "Increase contrast".to_string(),
                    suggested_color: Some("#F7F5EF".to_string()),
                    measured_ratio: Some(2.1),
                }],
                first_frame_ink_ratio: 0.4,
                static_span_sec: 0.0,
            },
        }
    }

    #[tokio::test]
    async fn concurrent_dom_and_vision_matches_sequential_ordering_fixes_and_score() {
        use super::checks::with_dom_audit_test_hook;
        use crate::swarm::test_support::{chat_reply, spawn_openrouter_stub, stub_client};
        use std::sync::{Arc, Mutex};

        let make_dom_hook = || -> super::checks::DomAuditTestHook {
            Arc::new(|_proj, only_ids| {
                let mut out = Vec::new();
                if only_ids.is_none_or(|ids| ids.contains("g1-c1")) {
                    out.push(make_dom_audit(
                        "g1-c1",
                        "Scene 1",
                        0.0,
                        "contrast_aa_failure",
                        QaSeverity::Issue,
                        "Low contrast on #copy",
                    ));
                }
                if only_ids.is_none_or(|ids| ids.contains("g1-c2")) {
                    out.push(make_dom_audit(
                        "g1-c2",
                        "Scene 2",
                        3.0,
                        "sweep_static",
                        QaSeverity::Warning,
                        "Static scene hold",
                    ));
                }
                Ok(out)
            })
        };

        let vision_baseline_json = json!({
            "summary": "Scene 1 has low contrast and spacing issues.",
            "issues": ["Scene 1 headline clipped"],
            "warnings": ["Scene 2 slight padding tightness"],
            "clip_fixes": [
                {
                    "clip_id": "g1-c1",
                    "severity": "issue",
                    "defect": "[contrast_aa_failure] Low contrast on #copy",
                    "fix_instruction": "Brighten text"
                },
                {
                    "clip_id": "g1-c1",
                    "severity": "issue",
                    "defect": "Headline clipped at right edge",
                    "fix_instruction": "Reduce font size"
                }
            ]
        })
        .to_string();

        // 1. Baseline pass: compare concurrent run_dom_and_vision_checks against sequential awaits.
        let (engine_conc, pid) = build_two_clip_gfx_engine();
        let proj_snapshot = engine_conc.project().clone();
        let backend_conc = TestBackendAdapter(ConcurrentQaMockBackend::new(engine_conc));
        let base_url_conc = spawn_openrouter_stub(vec![chat_reply(&vision_baseline_json)]).await;
        let client_conc = stub_client(base_url_conc);
        let base_url_seq = spawn_openrouter_stub(vec![chat_reply(&vision_baseline_json)]).await;
        let client_seq = stub_client(base_url_seq);
        let fallbacks: Vec<String> = Vec::new();
        let brand = BrandPlaybook::solaris_default();
        let cancel = CancellationToken::new();

        let concurrent_outcome = with_dom_audit_test_hook(
            make_dom_hook(),
            run_dom_and_vision_checks(
                &backend_conc,
                Some(&client_conc),
                Some(("stub/vision", fallbacks.as_slice())),
                false,
                &proj_snapshot,
                Some(&brand),
                &[],
                None,
                &cancel,
            ),
        )
        .await;

        let mut conc_checks = Vec::new();
        conc_checks.extend(concurrent_outcome.dom_checks);
        conc_checks.extend(concurrent_outcome.vision_checks);
        let mut conc_fixes = concurrent_outcome.vision.clip_fixes;
        let mut seen: HashSet<(String, String)> = conc_fixes
            .iter()
            .map(|f| (f.clip_id.trim().to_string(), f.defect.trim().to_string()))
            .collect();
        for fix in concurrent_outcome.dom_clip_fixes {
            if seen.insert((
                fix.clip_id.trim().to_string(),
                fix.defect.trim().to_string(),
            )) {
                conc_fixes.push(fix);
            }
        }

        let (seq_checks, seq_fixes, seq_frames, seq_summary) =
            with_dom_audit_test_hook(make_dom_hook(), async {
                let mut checks = Vec::new();
                let dom_fixes = check_gfx_dom_and_contrast(
                    &backend_conc,
                    &proj_snapshot,
                    Some(&brand),
                    &[],
                    None,
                    &cancel,
                    &mut checks,
                )
                .await;
                let mut vision = inspect_playback_frames(
                    &backend_conc,
                    Some(&client_seq),
                    Some(("stub/vision", fallbacks.as_slice())),
                    false,
                    &proj_snapshot,
                    None,
                    &cancel,
                    &mut checks,
                )
                .await;
                let mut seen_seq: HashSet<(String, String)> = vision
                    .clip_fixes
                    .iter()
                    .map(|f| (f.clip_id.trim().to_string(), f.defect.trim().to_string()))
                    .collect();
                for fix in dom_fixes {
                    if seen_seq.insert((
                        fix.clip_id.trim().to_string(),
                        fix.defect.trim().to_string(),
                    )) {
                        vision.clip_fixes.push(fix);
                    }
                }
                (
                    checks,
                    vision.clip_fixes,
                    vision.frames_inspected,
                    vision.multimodal_summary,
                )
            })
            .await;

        assert_eq!(conc_checks, seq_checks);
        assert_eq!(conc_fixes, seq_fixes);
        assert_eq!(concurrent_outcome.vision.frames_inspected, seq_frames);
        assert_eq!(concurrent_outcome.vision.multimodal_summary, seq_summary);

        // Verify strict ordering: all dom-audit-* before visual-frame-* and vision-*.
        let last_dom_idx = conc_checks
            .iter()
            .rposition(|c| c.id.starts_with("dom-audit-"))
            .expect("expected dom-audit checks");
        let first_visual_idx = conc_checks
            .iter()
            .position(|c| c.id.starts_with("visual-frame-"))
            .expect("expected visual-frame check");
        let first_vision_idx = conc_checks
            .iter()
            .position(|c| c.id.starts_with("vision-"))
            .expect("expected vision checks");
        assert!(last_dom_idx < first_visual_idx);
        assert!(first_visual_idx < first_vision_idx);

        // Verify deduplication order: vision fixes first, then unseen DOM fix (g1-c2).
        assert_eq!(conc_fixes.len(), 3);
        assert_eq!(conc_fixes[0].clip_id, "g1-c1");
        assert!(!conc_fixes[0].from_dom_audit);
        assert_eq!(conc_fixes[1].clip_id, "g1-c1");
        assert!(!conc_fixes[1].from_dom_audit);
        assert_eq!(conc_fixes[2].clip_id, "g1-c2");
        assert!(conc_fixes[2].from_dom_audit);

        // 2. End-to-end baseline + repair pass via run_qa_pass_with_options: verify ordering & score.
        let (engine_repair, _) = build_two_clip_gfx_engine();
        let backend_repair = TestBackendAdapter(ConcurrentQaMockBackend::new(engine_repair));
        let repair_html_reply = json!({
            "inline_html": r##"<div class="clip" data-start="0" data-duration="3" style="position:fixed;inset:0;width:100vw;height:100vh;"><p id="copy" style="color:#F7F5EF;">Repaired</p></div>"##
        })
        .to_string();
        let vision_clean_json = json!({
            "summary": "All repaired scenes clean.",
            "issues": [],
            "warnings": [],
            "clip_fixes": []
        })
        .to_string();
        // Call order:
        // 1: baseline vision QA
        // 2 & 3: repair LLM calls for g1-c1 and g1-c2
        // 4: repair verification vision QA (clean)
        let repair_url = spawn_openrouter_stub(vec![
            chat_reply(&vision_baseline_json),
            chat_reply(&repair_html_reply),
            chat_reply(&repair_html_reply),
            chat_reply(&vision_clean_json),
        ])
        .await;
        let repair_client = stub_client(repair_url);
        let dom_call_idx = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let dom_call_idx_hook = Arc::clone(&dom_call_idx);
        let repair_dom_hook: super::checks::DomAuditTestHook = Arc::new(move |_proj, only_ids| {
            let call = dom_call_idx_hook.fetch_add(1, Ordering::SeqCst);
            if call == 0 {
                Ok(vec![
                    make_dom_audit(
                        "g1-c1",
                        "Scene 1",
                        0.0,
                        "contrast_aa_failure",
                        QaSeverity::Issue,
                        "Low contrast on #copy",
                    ),
                    make_dom_audit(
                        "g1-c2",
                        "Scene 2",
                        3.0,
                        "sweep_static",
                        QaSeverity::Warning,
                        "Static scene hold",
                    ),
                ])
            } else {
                // Post-repair re-verification: clean DOM audit (0 findings).
                assert!(only_ids.is_some());
                Ok(vec![solaris_media_engine::ClipGfxDomAudit {
                    clip_id: "g1-c1".into(),
                    clip_label: "Scene 1".into(),
                    clip_start_sec: 0.0,
                    report: solaris_media_engine::GfxDomAuditReport::default(),
                }])
            }
        });

        type RoundSnapshot = (usize, u8, Vec<String>);
        let round_reports: Arc<Mutex<Vec<RoundSnapshot>>> = Arc::new(Mutex::new(Vec::new()));
        let round_reports_cb = Arc::clone(&round_reports);
        let progress_events: Arc<Mutex<Vec<(f32, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let progress_events_cb = Arc::clone(&progress_events);

        let on_round = move |rep: &QaReport, round: usize| {
            round_reports_cb.lock().unwrap().push((
                round,
                rep.score,
                rep.checks.iter().map(|c| c.id.clone()).collect(),
            ));
        };
        let on_prog = move |frac: f32, label: String| {
            progress_events_cb.lock().unwrap().push((frac, label));
        };

        let report = with_dom_audit_test_hook(
            repair_dom_hook,
            run_qa_pass_with_options(
                &backend_repair,
                Some(&repair_client),
                Some(("stub/vision", fallbacks.as_slice())),
                &pid,
                true,
                &CancellationToken::new(),
                None,
                QaPassOptions {
                    on_progress: Some(&on_prog),
                    on_round_report: Some(&on_round),
                    ..QaPassOptions::default()
                },
            ),
        )
        .await;

        assert!(
            report.passed,
            "expected repaired report to pass: {report:?}"
        );
        assert_eq!(report.score, 100);
        assert_eq!(dom_call_idx.load(Ordering::SeqCst), 2);
        let rounds = round_reports.lock().unwrap();
        assert_eq!(
            rounds.len(),
            2,
            "expected baseline round 0 and repair round 1"
        );
        assert_eq!(rounds[0].0, 0);
        assert!(
            rounds[0].1 <= 65,
            "baseline had issues so score must be <= 65"
        );
        assert_eq!(rounds[1].0, 1);
        assert_eq!(rounds[1].1, 100);

        // Verify baseline round 0 check order: dom-audit-* before visual-frame-* and vision-*.
        let r0_ids = &rounds[0].2;
        let r0_dom = r0_ids
            .iter()
            .rposition(|id| id.starts_with("dom-audit-"))
            .unwrap();
        let r0_frame = r0_ids
            .iter()
            .position(|id| id == "visual-frame-capture")
            .unwrap();
        let r0_vision = r0_ids
            .iter()
            .position(|id| id.starts_with("vision-"))
            .unwrap();
        assert!(r0_dom < r0_frame && r0_frame < r0_vision);

        // Verify progress telemetry ordering preserved.
        let progs = progress_events.lock().unwrap();
        assert!(
            progs
                .iter()
                .any(|(f, l)| (*f - 0.25).abs() < 1e-4 && l.contains("Vision QA"))
        );
        assert!(
            progs
                .iter()
                .any(|(_, l)| l.contains("re-verifying") && l.contains("pass 1"))
        );
    }

    #[tokio::test]
    async fn concurrent_dom_and_vision_runs_in_parallel_and_cuts_latency_on_baseline_and_repair() {
        use super::checks::with_dom_audit_test_hook;
        use crate::swarm::test_support::{chat_reply, spawn_openrouter_stub, stub_client};
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let d_dom = Duration::from_millis(150);
        let d_vision = Duration::from_millis(150);

        // 1. Baseline pass speedup test (D_dom = 150ms, D_vision = 150ms -> expect < 240ms).
        let (engine_base, pid_base) = build_two_clip_gfx_engine();
        let mut mock_base = ConcurrentQaMockBackend::new(engine_base);
        mock_base.capture_delay = d_vision;
        let in_flight_base = Arc::clone(&mock_base.in_flight);
        let max_in_flight_base = Arc::clone(&mock_base.max_in_flight);
        let backend_base = TestBackendAdapter(mock_base);

        let dom_hook_base: super::checks::DomAuditTestHook = Arc::new(move |_proj, _only_ids| {
            let active = in_flight_base.fetch_add(1, Ordering::SeqCst) + 1;
            max_in_flight_base.fetch_max(active, Ordering::SeqCst);
            std::thread::sleep(d_dom);
            in_flight_base.fetch_sub(1, Ordering::SeqCst);
            Ok(vec![solaris_media_engine::ClipGfxDomAudit {
                clip_id: "g1-c1".into(),
                clip_label: "Scene 1".into(),
                clip_start_sec: 0.0,
                report: solaris_media_engine::GfxDomAuditReport::default(),
            }])
        });

        let start_base = Instant::now();
        let report_base = with_dom_audit_test_hook(
            dom_hook_base,
            run_qa_pass(
                &backend_base,
                None,
                None,
                &pid_base,
                false,
                &CancellationToken::new(),
                None,
            ),
        )
        .await;
        let elapsed_base = start_base.elapsed();
        eprintln!(
            "[qa-bench] baseline pass (D_dom={}ms, D_vision={}ms): elapsed={}ms, max_in_flight={}",
            d_dom.as_millis(),
            d_vision.as_millis(),
            elapsed_base.as_millis(),
            backend_base.max_in_flight.load(Ordering::SeqCst)
        );
        assert!(report_base.passed);
        assert!(
            backend_base.max_in_flight.load(Ordering::SeqCst) >= 2,
            "DOM audit and vision inspection must execute concurrently"
        );
        assert!(
            elapsed_base < Duration::from_millis(240),
            "baseline pass took {:?}, expected < 240ms (sequential would be >= 300ms)",
            elapsed_base
        );

        // 2. 2-round repair pass speedup test (baseline + 2 repair verification passes = 3 concurrent stages).
        let (engine_rep, pid_rep) = build_two_clip_gfx_engine();
        let mut mock_rep = ConcurrentQaMockBackend::new(engine_rep);
        mock_rep.capture_delay = d_vision;
        let in_flight_rep = Arc::clone(&mock_rep.in_flight);
        let max_in_flight_rep = Arc::clone(&mock_rep.max_in_flight);
        let backend_rep = TestBackendAdapter(mock_rep);

        let dom_round_counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let dom_round_counter_hook = Arc::clone(&dom_round_counter);
        let dom_hook_rep: super::checks::DomAuditTestHook = Arc::new(move |_proj, _only_ids| {
            let active = in_flight_rep.fetch_add(1, Ordering::SeqCst) + 1;
            max_in_flight_rep.fetch_max(active, Ordering::SeqCst);
            std::thread::sleep(d_dom);
            in_flight_rep.fetch_sub(1, Ordering::SeqCst);
            let call = dom_round_counter_hook.fetch_add(1, Ordering::SeqCst);
            match call {
                0 => Ok(vec![
                    make_dom_audit(
                        "g1-c1",
                        "Scene 1",
                        0.0,
                        "contrast_aa_failure",
                        QaSeverity::Issue,
                        "Low contrast #1",
                    ),
                    make_dom_audit(
                        "g1-c2",
                        "Scene 2",
                        3.0,
                        "contrast_aa_failure",
                        QaSeverity::Issue,
                        "Low contrast #2",
                    ),
                ]),
                1 => Ok(vec![make_dom_audit(
                    "g1-c2",
                    "Scene 2",
                    3.0,
                    "sweep_static",
                    QaSeverity::Warning,
                    "Still slightly static",
                )]),
                _ => Ok(vec![solaris_media_engine::ClipGfxDomAudit {
                    clip_id: "g1-c2".into(),
                    clip_label: "Scene 2".into(),
                    clip_start_sec: 3.0,
                    report: solaris_media_engine::GfxDomAuditReport::default(),
                }]),
            }
        });

        let vision_r0 = json!({
            "summary": "Two issues.",
            "issues": ["Scene 1 contrast", "Scene 2 contrast"],
            "warnings": [],
            "clip_fixes": [
                {"clip_id": "g1-c1", "severity": "issue", "defect": "Low contrast #1", "fix_instruction": "Fix 1"},
                {"clip_id": "g1-c2", "severity": "issue", "defect": "Low contrast #2", "fix_instruction": "Fix 2"}
            ]
        })
        .to_string();
        let repair_html_1 = json!({
            "inline_html": r##"<div class="clip" data-start="0" data-duration="3" style="position:fixed;inset:0;width:100vw;height:100vh;"><p id="copy" style="color:#F7F5EF;">Repaired R1</p></div>"##
        })
        .to_string();
        let vision_r1 = json!({
            "summary": "Scene 1 fixed, Scene 2 still needs polish.",
            "issues": ["Scene 2 edge clipping"],
            "warnings": [],
            "clip_fixes": [
                {"clip_id": "g1-c2", "severity": "issue", "defect": "Scene 2 edge clipping", "fix_instruction": "Fix 2b"}
            ]
        })
        .to_string();
        let repair_html_2 = json!({
            "inline_html": r##"<div class="clip" data-start="0" data-duration="3" style="position:fixed;inset:0;width:100vw;height:100vh;"><p id="copy" style="color:#F7F5EF;">Repaired R2</p></div>"##
        })
        .to_string();
        let vision_r2 = json!({
            "summary": "All clean after round 2.",
            "issues": [],
            "warnings": [],
            "clip_fixes": []
        })
        .to_string();

        // Call sequence:
        // 1: baseline vision QA
        // 2, 3: round 1 repairs (g1-c1, g1-c2)
        // 4: round 1 re-verify vision QA (still 1 issue on g1-c2 -> triggers round 2)
        // 5: round 2 repair (g1-c2)
        // 6: round 2 re-verify vision QA (clean -> passes)
        let rep_url = spawn_openrouter_stub(vec![
            chat_reply(&vision_r0),
            chat_reply(&repair_html_1),
            chat_reply(&repair_html_1),
            chat_reply(&vision_r1),
            chat_reply(&repair_html_2),
            chat_reply(&vision_r2),
        ])
        .await;
        let rep_client = stub_client(rep_url);
        let fallbacks: Vec<String> = Vec::new();

        let start_rep = Instant::now();
        let report_rep = with_dom_audit_test_hook(
            dom_hook_rep,
            run_qa_pass(
                &backend_rep,
                Some(&rep_client),
                Some(("stub/vision", fallbacks.as_slice())),
                &pid_rep,
                true,
                &CancellationToken::new(),
                None,
            ),
        )
        .await;
        let elapsed_rep = start_rep.elapsed();
        eprintln!(
            "[qa-bench] 2-round repair pass (3 stages x D_dom={}ms, D_vision={}ms): elapsed={}ms, dom_calls={}, max_in_flight={}",
            d_dom.as_millis(),
            d_vision.as_millis(),
            elapsed_rep.as_millis(),
            dom_round_counter.load(Ordering::SeqCst),
            backend_rep.max_in_flight.load(Ordering::SeqCst)
        );
        assert!(
            report_rep.passed,
            "expected 2-round repair pass to succeed: {report_rep:?}"
        );
        assert_eq!(
            dom_round_counter.load(Ordering::SeqCst),
            3,
            "expected baseline + 2 repair verification stages"
        );
        assert!(
            elapsed_rep < Duration::from_millis(720),
            "2-round repair pass took {:?}, expected < 720ms (sequential would be >= 900ms)",
            elapsed_rep
        );
    }

    #[tokio::test]
    async fn concurrent_dom_and_vision_respects_cancellation_before_and_during_stage() {
        use super::checks::with_dom_audit_test_hook;
        use std::sync::Arc;

        // 1. Pre-cancelled token: neither load_brand_fonts nor Chromium DOM audit nor frame capture runs.
        let (engine_pre, pid_pre) = build_two_clip_gfx_engine();
        let backend_pre = TestBackendAdapter(ConcurrentQaMockBackend::new(engine_pre));
        let dom_launches_pre = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let dom_launches_pre_hook = Arc::clone(&dom_launches_pre);
        let hook_pre: super::checks::DomAuditTestHook = Arc::new(move |_proj, _ids| {
            dom_launches_pre_hook.fetch_add(1, Ordering::SeqCst);
            Ok(Vec::new())
        });
        let cancel_pre = CancellationToken::new();
        cancel_pre.cancel();

        let report_pre = with_dom_audit_test_hook(
            hook_pre,
            run_qa_pass(&backend_pre, None, None, &pid_pre, false, &cancel_pre, None),
        )
        .await;

        assert!(!report_pre.passed);
        assert!(report_pre.checks.iter().any(|c| c.id == "qa-cancelled"));
        assert_eq!(backend_pre.load_brand_fonts_calls.load(Ordering::SeqCst), 0);
        assert_eq!(dom_launches_pre.load(Ordering::SeqCst), 0);
        assert_eq!(backend_pre.capture_batch_calls.load(Ordering::SeqCst), 0);

        // 2. Cancelled during load_brand_fonts: spawn_blocking Chromium DOM audit must NOT start.
        let (engine_mid, pid_mid) = build_two_clip_gfx_engine();
        let cancel_mid = CancellationToken::new();
        let mut mock_mid = ConcurrentQaMockBackend::new(engine_mid);
        mock_mid.cancel_on_load_fonts = Some(cancel_mid.clone());
        let backend_mid = TestBackendAdapter(mock_mid);
        let dom_launches_mid = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let dom_launches_mid_hook = Arc::clone(&dom_launches_mid);
        let hook_mid: super::checks::DomAuditTestHook = Arc::new(move |_proj, _ids| {
            dom_launches_mid_hook.fetch_add(1, Ordering::SeqCst);
            Ok(Vec::new())
        });

        let report_mid = with_dom_audit_test_hook(
            hook_mid,
            run_qa_pass(&backend_mid, None, None, &pid_mid, false, &cancel_mid, None),
        )
        .await;

        assert!(!report_mid.passed);
        assert!(report_mid.checks.iter().any(|c| c.id == "qa-cancelled"));
        assert_eq!(backend_mid.load_brand_fonts_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            dom_launches_mid.load(Ordering::SeqCst),
            0,
            "cancelled pass must not launch Chromium audit after load_brand_fonts"
        );
    }

    #[tokio::test]
    async fn concurrent_dom_and_vision_isolates_dom_skip_and_vision_errors() {
        use super::checks::with_dom_audit_test_hook;
        use crate::swarm::test_support::{chat_reply, spawn_openrouter_stub, stub_client};
        use std::sync::Arc;
        use tokio::io::AsyncWriteExt;
        use tokio::net::TcpListener;

        let fallbacks: Vec<String> = Vec::new();

        // 1. DOM audit skipped (ToolchainUnavailable) -> vision inspection still completes and populates checks & fixes.
        let (engine_a, pid_a) = build_two_clip_gfx_engine();
        let backend_a = TestBackendAdapter(ConcurrentQaMockBackend::new(engine_a));
        let vision_reply = json!({
            "summary": "Vision still ran cleanly.",
            "issues": ["Headline misaligned"],
            "warnings": [],
            "clip_fixes": [
                {"clip_id": "g1-c1", "severity": "issue", "defect": "Headline misaligned", "fix_instruction": "Center headline"}
            ]
        })
        .to_string();
        let url_a = spawn_openrouter_stub(vec![chat_reply(&vision_reply)]).await;
        let client_a = stub_client(url_a);
        let dom_skip_hook: super::checks::DomAuditTestHook = Arc::new(|_proj, _ids| {
            Err(solaris_media_engine::MediaError::ToolchainUnavailable(
                "mock chromium missing".into(),
            ))
        });

        let report_a = with_dom_audit_test_hook(
            dom_skip_hook,
            run_qa_pass(
                &backend_a,
                Some(&client_a),
                Some(("stub/vision", fallbacks.as_slice())),
                &pid_a,
                false,
                &CancellationToken::new(),
                None,
            ),
        )
        .await;

        let dom_skip_idx = report_a
            .checks
            .iter()
            .position(|c| c.id == "dom-audit-skipped" && c.severity == QaSeverity::Warning)
            .expect("expected dom-audit-skipped warning");
        let frame_idx = report_a
            .checks
            .iter()
            .position(|c| c.id == "visual-frame-capture")
            .expect("expected visual-frame-capture from healthy vision stage");
        let vision_issue_idx = report_a
            .checks
            .iter()
            .position(|c| c.id.starts_with("vision-issue-"))
            .expect("expected vision issue from healthy vision stage");
        assert!(dom_skip_idx < frame_idx && frame_idx < vision_issue_idx);
        assert_eq!(
            report_a.multimodal_summary.as_deref(),
            Some("Vision still ran cleanly.")
        );

        // 2. Vision QA fails (HTTP 500) -> DOM audit still completes and populates dom-audit-* checks and fixes.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let err_addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let body = r#"{"error":{"message":"simulated upstream 500"}}"#;
                    let resp = format!(
                        "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        let err_client = stub_client(format!("http://{err_addr}"));

        let (engine_b, pid_b) = build_two_clip_gfx_engine();
        let proj_b = engine_b.project().clone();
        let backend_b = TestBackendAdapter(ConcurrentQaMockBackend::new(engine_b));
        let dom_ok_hook: super::checks::DomAuditTestHook = Arc::new(|_proj, _ids| {
            Ok(vec![make_dom_audit(
                "g1-c1",
                "Scene 1",
                0.0,
                "contrast_aa_failure",
                QaSeverity::Issue,
                "Low contrast on #copy",
            )])
        });

        let stage_b = with_dom_audit_test_hook(
            Arc::clone(&dom_ok_hook),
            run_dom_and_vision_checks(
                &backend_b,
                Some(&err_client),
                Some(("stub/vision", fallbacks.as_slice())),
                false,
                &proj_b,
                Some(&BrandPlaybook::solaris_default()),
                &[],
                None,
                &CancellationToken::new(),
            ),
        )
        .await;
        assert_eq!(stage_b.dom_clip_fixes.len(), 1);
        assert_eq!(stage_b.dom_clip_fixes[0].clip_id, "g1-c1");
        assert!(
            stage_b
                .dom_checks
                .iter()
                .any(|c| c.id.starts_with("dom-audit-g1-c1-"))
        );
        assert!(
            stage_b
                .vision_checks
                .iter()
                .any(|c| c.id == "vision-qa-error" && c.severity == QaSeverity::Warning)
        );

        let report_b = with_dom_audit_test_hook(
            dom_ok_hook,
            run_qa_pass(
                &backend_b,
                Some(&err_client),
                Some(("stub/vision", fallbacks.as_slice())),
                &pid_b,
                false,
                &CancellationToken::new(),
                None,
            ),
        )
        .await;
        let dom_idx = report_b
            .checks
            .iter()
            .position(|c| c.id.starts_with("dom-audit-g1-c1-"))
            .expect("expected dom-audit check despite vision error");
        let vision_err_idx = report_b
            .checks
            .iter()
            .position(|c| c.id == "vision-qa-error")
            .expect("expected vision-qa-error warning");
        assert!(dom_idx < vision_err_idx);
    }
}
