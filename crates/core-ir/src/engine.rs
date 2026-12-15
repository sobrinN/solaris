use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::commands::{
    AgentRole, CommandMeta, EngineEvent, OpResult, ProjectDelta, TimelineCommand,
};
use crate::error::CoreError;
use crate::model::{
    AudioSettings, CanvasConfig, CaptionBlock, Clip, ClipKind, ColorGrade, GfxInstance, MediaAsset,
    MediaIntelligenceManifest, MediaKind, OpLogEntry, Project, SmartReframeBox, Track, Transform2D,
    TransitionSpec,
};
use crate::registry::MAX_GFX_HTML_BYTES;

const TRACK_LOCK_TTL_SECS: i64 = 300;
const MAX_UNDO_ENTRIES: usize = 100;
pub const MAX_BATCH_COMMANDS: usize = 256;

fn ensure_finite(val: f64, label: &str) -> Result<(), CoreError> {
    if !val.is_finite() {
        return Err(CoreError::InvalidOperation(format!(
            "{label} must be a finite number"
        )));
    }
    Ok(())
}

fn ensure_finite_span(
    start_sec: f64,
    duration_sec: f64,
    source_in_sec: f64,
) -> Result<(), CoreError> {
    ensure_finite(start_sec, "start_sec")?;
    ensure_finite(duration_sec, "duration_sec")?;
    ensure_finite(source_in_sec, "source_in_sec")?;
    ensure_finite(start_sec + duration_sec, "start_sec + duration_sec")?;
    ensure_finite(source_in_sec + duration_sec, "source_in_sec + duration_sec")?;
    Ok(())
}

fn validate_gfx_instance(gfx: &GfxInstance) -> Result<(), CoreError> {
    if let Some(html) = &gfx.inline_html
        && html.len() > MAX_GFX_HTML_BYTES
    {
        return Err(CoreError::InvalidOperation(format!(
            "gfx inline_html exceeds maximum size of {MAX_GFX_HTML_BYTES} bytes"
        )));
    }
    for (idx, assertion) in gfx.motion_assertions.iter().enumerate() {
        if assertion.selector.trim().is_empty() {
            return Err(CoreError::InvalidOperation(format!(
                "gfx motion_assertions[{idx}].selector cannot be empty"
            )));
        }
        if let Some(min_op) = assertion.min_opacity {
            ensure_finite(min_op, &format!("motion_assertions[{idx}].min_opacity"))?;
            if !(0.0..=1.0).contains(&min_op) {
                return Err(CoreError::InvalidOperation(format!(
                    "gfx motion_assertions[{idx}].min_opacity must be within [0.0, 1.0]"
                )));
            }
        }
        if let Some(vis_t) = assertion.visible_at_sec {
            ensure_finite(vis_t, &format!("motion_assertions[{idx}].visible_at_sec"))?;
            if vis_t < 0.0 {
                return Err(CoreError::InvalidOperation(format!(
                    "gfx motion_assertions[{idx}].visible_at_sec must be >= 0"
                )));
            }
        }
    }
    Ok(())
}

fn validate_smart_reframe(rf: &SmartReframeBox, prefix: &str) -> Result<(), CoreError> {
    ensure_finite(rf.x, &format!("{prefix}.x"))?;
    ensure_finite(rf.y, &format!("{prefix}.y"))?;
    ensure_finite(rf.width, &format!("{prefix}.width"))?;
    ensure_finite(rf.height, &format!("{prefix}.height"))?;
    if rf.x < 0.0 || rf.y < 0.0 || rf.width <= 0.0 || rf.height <= 0.0 {
        return Err(CoreError::InvalidOperation(format!(
            "{prefix} requires x >= 0, y >= 0, width > 0, height > 0"
        )));
    }
    Ok(())
}

fn validate_transform(t: &Transform2D) -> Result<(), CoreError> {
    ensure_finite(t.x, "transform.x")?;
    ensure_finite(t.y, "transform.y")?;
    ensure_finite(t.scale, "transform.scale")?;
    ensure_finite(t.rotation_deg, "transform.rotation_deg")?;
    ensure_finite(t.opacity, "transform.opacity")?;
    if t.scale <= 0.0 {
        return Err(CoreError::InvalidOperation(
            "transform.scale must be > 0".to_string(),
        ));
    }
    if !(0.0..=1.0).contains(&t.opacity) {
        return Err(CoreError::InvalidOperation(
            "transform.opacity must be within [0.0, 1.0]".to_string(),
        ));
    }
    if let Some(rf) = &t.smart_reframe {
        validate_smart_reframe(rf, "transform.smart_reframe")?;
    }
    Ok(())
}

fn validate_audio_settings(audio: &AudioSettings) -> Result<(), CoreError> {
    ensure_finite(audio.gain_db, "audio.gain_db")?;
    ensure_finite(audio.duck_target_db, "audio.duck_target_db")?;
    ensure_finite(audio.fade_in_sec, "audio.fade_in_sec")?;
    ensure_finite(audio.fade_out_sec, "audio.fade_out_sec")?;
    if audio.fade_in_sec < 0.0 || audio.fade_out_sec < 0.0 {
        return Err(CoreError::InvalidOperation(
            "audio fade_in_sec and fade_out_sec must be >= 0".to_string(),
        ));
    }
    if let Some(hz) = audio.highpass_hz {
        ensure_finite(hz, "audio.highpass_hz")?;
        if hz <= 0.0 {
            return Err(CoreError::InvalidOperation(
                "audio highpass_hz must be > 0".to_string(),
            ));
        }
    }
    if let Some(db) = audio.presence_db {
        ensure_finite(db, "audio.presence_db")?;
    }
    Ok(())
}

fn validate_color_grade(grade: &ColorGrade) -> Result<(), CoreError> {
    for (val, label) in [
        (grade.lift.r, "lift.r"),
        (grade.lift.g, "lift.g"),
        (grade.lift.b, "lift.b"),
        (grade.gamma.r, "gamma.r"),
        (grade.gamma.g, "gamma.g"),
        (grade.gamma.b, "gamma.b"),
        (grade.gain.r, "gain.r"),
        (grade.gain.g, "gain.g"),
        (grade.gain.b, "gain.b"),
        (grade.temp, "temp"),
        (grade.tint, "tint"),
        (grade.contrast, "contrast"),
        (grade.saturation, "saturation"),
        (grade.exposure, "exposure"),
        (grade.brightness, "brightness"),
        (grade.lut_intensity, "lut_intensity"),
        (grade.vignette, "vignette"),
        (grade.grain, "grain"),
    ] {
        ensure_finite(val, label)?;
    }
    if grade.contrast < 0.0 || grade.saturation < 0.0 {
        return Err(CoreError::InvalidOperation(
            "grade contrast and saturation must be >= 0".to_string(),
        ));
    }
    if !(0.0..=1.0).contains(&grade.lut_intensity) {
        return Err(CoreError::InvalidOperation(
            "grade lut_intensity must be within [0.0, 1.0]".to_string(),
        ));
    }
    if !(0.0..=1.0).contains(&grade.vignette) {
        return Err(CoreError::InvalidOperation(
            "grade vignette must be within [0.0, 1.0]".to_string(),
        ));
    }
    if !(0.0..=1.0).contains(&grade.grain) {
        return Err(CoreError::InvalidOperation(
            "grade grain must be within [0.0, 1.0]".to_string(),
        ));
    }
    Ok(())
}

fn validate_transition(spec: &TransitionSpec) -> Result<(), CoreError> {
    ensure_finite(spec.duration_sec, "transition_in.duration_sec")?;
    if !(0.05..=5.0).contains(&spec.duration_sec) {
        return Err(CoreError::InvalidOperation(
            "transition duration_sec must be within [0.05, 5.0]".to_string(),
        ));
    }
    Ok(())
}

fn validate_playback_rate(rate: f64) -> Result<(), CoreError> {
    ensure_finite(rate, "playback_rate")?;
    if !(0.25..=4.0).contains(&rate) {
        return Err(CoreError::InvalidOperation(
            "playback_rate must be within [0.25, 4.0]".to_string(),
        ));
    }
    Ok(())
}

fn validate_caption_block(caption: &CaptionBlock) -> Result<(), CoreError> {
    for (idx, word) in caption.words.iter().enumerate() {
        ensure_finite(word.start_sec, &format!("caption.words[{idx}].start_sec"))?;
        ensure_finite(word.end_sec, &format!("caption.words[{idx}].end_sec"))?;
        if word.start_sec < 0.0 || word.end_sec < word.start_sec {
            return Err(CoreError::InvalidOperation(format!(
                "caption.words[{idx}] requires 0 <= start_sec <= end_sec"
            )));
        }
    }
    Ok(())
}

fn validate_intelligence(intel: &MediaIntelligenceManifest) -> Result<(), CoreError> {
    ensure_finite(intel.duration_sec, "intelligence.duration_sec")?;
    if intel.duration_sec < 0.0 {
        return Err(CoreError::InvalidOperation(
            "intelligence.duration_sec must be >= 0".to_string(),
        ));
    }
    if let Some(fps) = intel.fps {
        ensure_finite(fps, "intelligence.fps")?;
        if fps <= 0.0 {
            return Err(CoreError::InvalidOperation(
                "intelligence.fps must be > 0".to_string(),
            ));
        }
    }
    if let Some(lufs) = intel.integrated_lufs {
        ensure_finite(lufs, "intelligence.integrated_lufs")?;
    }
    if intel.waveform_peaks.iter().any(|p| !p.is_finite()) {
        return Err(CoreError::InvalidOperation(
            "intelligence.waveform_peaks must contain finite numbers".to_string(),
        ));
    }
    for (idx, s) in intel.silences.iter().enumerate() {
        ensure_finite(
            s.start_sec,
            &format!("intelligence.silences[{idx}].start_sec"),
        )?;
        ensure_finite(s.end_sec, &format!("intelligence.silences[{idx}].end_sec"))?;
        if s.start_sec < 0.0 || s.end_sec < s.start_sec {
            return Err(CoreError::InvalidOperation(format!(
                "intelligence.silences[{idx}] requires 0 <= start_sec <= end_sec"
            )));
        }
    }
    for (idx, &b) in intel.beats.iter().enumerate() {
        ensure_finite(b, &format!("intelligence.beats[{idx}]"))?;
        if b < 0.0 {
            return Err(CoreError::InvalidOperation(format!(
                "intelligence.beats[{idx}] must be >= 0"
            )));
        }
    }
    if let Some(bpm) = intel.bpm {
        ensure_finite(bpm, "intelligence.bpm")?;
        if bpm <= 0.0 {
            return Err(CoreError::InvalidOperation(
                "intelligence.bpm must be > 0".to_string(),
            ));
        }
    }
    if let Some(conf) = intel.bpm_confidence {
        ensure_finite(conf, "intelligence.bpm_confidence")?;
        if !(0.0..=1.0).contains(&conf) {
            return Err(CoreError::InvalidOperation(
                "intelligence.bpm_confidence must be between 0 and 1".to_string(),
            ));
        }
    }
    for (idx, &db) in intel.downbeats_sec.iter().enumerate() {
        ensure_finite(db, &format!("intelligence.downbeats_sec[{idx}]"))?;
        if db < 0.0 {
            return Err(CoreError::InvalidOperation(format!(
                "intelligence.downbeats_sec[{idx}] must be >= 0"
            )));
        }
    }
    for (idx, sec) in intel.energy_sections.iter().enumerate() {
        ensure_finite(
            sec.start_sec,
            &format!("intelligence.energy_sections[{idx}].start_sec"),
        )?;
        ensure_finite(
            sec.end_sec,
            &format!("intelligence.energy_sections[{idx}].end_sec"),
        )?;
        ensure_finite(
            sec.energy_level,
            &format!("intelligence.energy_sections[{idx}].energy_level"),
        )?;
        if sec.start_sec < 0.0 || sec.end_sec < sec.start_sec {
            return Err(CoreError::InvalidOperation(format!(
                "intelligence.energy_sections[{idx}] requires 0 <= start_sec <= end_sec"
            )));
        }
        if sec.energy_level < 0.0 {
            return Err(CoreError::InvalidOperation(format!(
                "intelligence.energy_sections[{idx}].energy_level must be >= 0"
            )));
        }
    }
    if let Some(onset) = intel.sfx_peak_onset_sec {
        ensure_finite(onset, "intelligence.sfx_peak_onset_sec")?;
        if onset < 0.0 {
            return Err(CoreError::InvalidOperation(
                "intelligence.sfx_peak_onset_sec must be >= 0".to_string(),
            ));
        }
    }
    if let Some(decay) = intel.sfx_tail_decay_sec {
        ensure_finite(decay, "intelligence.sfx_tail_decay_sec")?;
        if decay < 0.0 {
            return Err(CoreError::InvalidOperation(
                "intelligence.sfx_tail_decay_sec must be >= 0".to_string(),
            ));
        }
    }
    for (idx, &c) in intel.scene_cuts.iter().enumerate() {
        ensure_finite(c, &format!("intelligence.scene_cuts[{idx}]"))?;
        if c < 0.0 {
            return Err(CoreError::InvalidOperation(format!(
                "intelligence.scene_cuts[{idx}] must be >= 0"
            )));
        }
    }
    if let Some(rf) = &intel.default_reframe {
        validate_smart_reframe(rf, "intelligence.default_reframe")?;
    }
    for (idx, w) in intel.transcript.iter().enumerate() {
        ensure_finite(
            w.start_sec,
            &format!("intelligence.transcript[{idx}].start_sec"),
        )?;
        ensure_finite(
            w.end_sec,
            &format!("intelligence.transcript[{idx}].end_sec"),
        )?;
        if w.start_sec < 0.0 || w.end_sec < w.start_sec {
            return Err(CoreError::InvalidOperation(format!(
                "intelligence.transcript[{idx}] requires 0 <= start_sec <= end_sec"
            )));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackLock {
    pub holder_agent_id: String,
    pub role: AgentRole,
    pub acquired_at: DateTime<Utc>,
}

#[derive(Debug, Default)]
struct DeltaTracker {
    touched_tracks: Vec<String>,
    upserted_media_ids: Vec<String>,
    removed_media_ids: Vec<String>,
    active_grade_changed: bool,
    canvas_changed: bool,
    brand_playbook_changed: bool,
}

impl DeltaTracker {
    fn touch_track(&mut self, track_id: &str) {
        if !self.touched_tracks.iter().any(|id| id == track_id) {
            self.touched_tracks.push(track_id.to_string());
        }
    }

    fn upsert_media(&mut self, media_id: &str) {
        if !self.upserted_media_ids.iter().any(|id| id == media_id) {
            self.upserted_media_ids.push(media_id.to_string());
        }
    }

    fn remove_media(&mut self, media_id: &str) {
        self.upserted_media_ids.retain(|id| id != media_id);
        if !self.removed_media_ids.iter().any(|id| id == media_id) {
            self.removed_media_ids.push(media_id.to_string());
        }
    }

    fn into_delta(
        self,
        project: &Project,
        base_revision: u64,
        activity_entry: OpLogEntry,
    ) -> ProjectDelta {
        let updated_tracks = if self.touched_tracks.is_empty() {
            Vec::new()
        } else {
            project
                .tracks
                .iter()
                .filter(|t| self.touched_tracks.iter().any(|id| id == &t.id))
                .cloned()
                .collect()
        };
        let upserted_media = if self.upserted_media_ids.is_empty() {
            Vec::new()
        } else {
            project
                .media_pool
                .iter()
                .filter(|m| self.upserted_media_ids.iter().any(|id| id == &m.id))
                .cloned()
                .collect()
        };
        ProjectDelta {
            base_revision,
            revision: project.revision,
            updated_at: project.updated_at,
            activity_entry,
            updated_tracks,
            upserted_media,
            removed_media_ids: self.removed_media_ids,
            active_grade: self
                .active_grade_changed
                .then(|| project.active_grade.clone()),
            canvas: self.canvas_changed.then(|| project.canvas.clone()),
            brand_playbook_id: self
                .brand_playbook_changed
                .then(|| project.brand_playbook_id.clone()),
        }
    }
}

#[derive(Debug, Clone)]
struct HistoryMediaAsset {
    id: String,
    name: String,
    kind: MediaKind,
    role_hint: String,
    path: String,
    added_at: DateTime<Utc>,
}

impl HistoryMediaAsset {
    fn from_asset(asset: &MediaAsset) -> Self {
        Self {
            id: asset.id.clone(),
            name: asset.name.clone(),
            kind: asset.kind,
            role_hint: asset.role_hint.clone(),
            path: asset.path.clone(),
            added_at: asset.added_at,
        }
    }

    fn into_asset(self, intelligence: MediaIntelligenceManifest) -> MediaAsset {
        MediaAsset {
            id: self.id,
            name: self.name,
            kind: self.kind,
            role_hint: self.role_hint,
            path: self.path,
            added_at: self.added_at,
            intelligence,
        }
    }
}

#[derive(Debug, Clone)]
struct HistorySnapshot {
    id: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    revision: u64,
    canvas: CanvasConfig,
    brand_playbook_id: String,
    media_pool: Vec<HistoryMediaAsset>,
    tracks: Vec<Track>,
    active_grade: ColorGrade,
}

impl HistorySnapshot {
    fn from_project(project: &Project) -> Self {
        Self {
            id: project.id.clone(),
            created_at: project.created_at,
            updated_at: project.updated_at,
            revision: project.revision,
            canvas: project.canvas.clone(),
            brand_playbook_id: project.brand_playbook_id.clone(),
            media_pool: project
                .media_pool
                .iter()
                .map(HistoryMediaAsset::from_asset)
                .collect(),
            tracks: project.tracks.clone(),
            active_grade: project.active_grade.clone(),
        }
    }

    fn into_project(
        self,
        name: String,
        prompt: String,
        activity_log: Vec<OpLogEntry>,
        live_intel: &mut HashMap<String, MediaIntelligenceManifest>,
        removed_intel: &mut HashMap<String, MediaIntelligenceManifest>,
    ) -> Project {
        let media_pool = self
            .media_pool
            .into_iter()
            .map(|asset| {
                let intelligence = live_intel
                    .remove(&asset.id)
                    .or_else(|| removed_intel.remove(&asset.id))
                    .unwrap_or_default();
                asset.into_asset(intelligence)
            })
            .collect();
        Project {
            id: self.id,
            name,
            prompt,
            created_at: self.created_at,
            updated_at: self.updated_at,
            revision: self.revision,
            canvas: self.canvas,
            brand_playbook_id: self.brand_playbook_id,
            media_pool,
            tracks: self.tracks,
            active_grade: self.active_grade,
            activity_log,
        }
    }
}

#[derive(Debug, Clone)]
struct HistoryEntry {
    snapshot: HistorySnapshot,
    summary: String,
}

#[derive(Debug, Clone)]
pub struct ProjectEngine {
    project: Project,
    undo_stack: VecDeque<HistoryEntry>,
    redo_stack: Vec<HistoryEntry>,
    removed_media_intel: HashMap<String, MediaIntelligenceManifest>,
    track_locks: HashMap<String, TrackLock>,
}

impl ProjectEngine {
    pub fn new(project: Project) -> Self {
        Self {
            project,
            undo_stack: VecDeque::new(),
            redo_stack: Vec::new(),
            removed_media_intel: HashMap::new(),
            track_locks: HashMap::new(),
        }
    }

    fn prune_removed_media_intel(&mut self) {
        if self.removed_media_intel.is_empty() {
            return;
        }
        self.removed_media_intel.retain(|media_id, _| {
            self.undo_stack
                .iter()
                .any(|e| e.snapshot.media_pool.iter().any(|m| m.id == *media_id))
                || self
                    .redo_stack
                    .iter()
                    .any(|e| e.snapshot.media_pool.iter().any(|m| m.id == *media_id))
        });
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    pub fn project_arc(&self) -> Arc<Project> {
        Arc::new(self.project.clone())
    }

    pub fn track_locks(&self) -> &HashMap<String, TrackLock> {
        &self.track_locks
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn update_metadata(
        &mut self,
        name: Option<String>,
        prompt: Option<String>,
    ) -> Result<EngineEvent, CoreError> {
        if let Some(raw_name) = name {
            let trimmed = raw_name.trim();
            if trimmed.is_empty() {
                return Err(CoreError::InvalidOperation(
                    "project name cannot be empty".to_string(),
                ));
            }
            if trimmed.chars().count() > 160 {
                return Err(CoreError::InvalidOperation(
                    "project name exceeds 160 characters".to_string(),
                ));
            }
            self.project.name = trimmed.to_string();
        }
        if let Some(raw_prompt) = prompt {
            self.project.prompt = raw_prompt;
        }
        self.project.revision = self.project.revision.saturating_add(1);
        self.project.updated_at = Utc::now();
        Ok(EngineEvent::ProjectReset {
            project_id: self.project.id.clone(),
            revision: self.project.revision,
            reason: "metadata_updated".to_string(),
            project: Arc::new(self.project.clone()),
        })
    }

    fn prune_expired_locks(&mut self) {
        let now = Utc::now();
        self.track_locks
            .retain(|_, lock| (now - lock.acquired_at).num_seconds() < TRACK_LOCK_TTL_SECS);
    }

    pub fn acquire_track_lock(
        &mut self,
        track_id: &str,
        agent_id: impl Into<String>,
        role: AgentRole,
    ) -> Result<EngineEvent, CoreError> {
        self.prune_expired_locks();
        if !self.project.tracks.iter().any(|t| t.id == track_id) {
            return Err(CoreError::TrackNotFound(track_id.to_string()));
        }
        let agent_id = agent_id.into();
        if let Some(existing) = self.track_locks.get(track_id)
            && existing.holder_agent_id != agent_id
        {
            return Err(CoreError::TrackLocked {
                track_id: track_id.to_string(),
                holder: existing.holder_agent_id.clone(),
            });
        }
        self.track_locks.insert(
            track_id.to_string(),
            TrackLock {
                holder_agent_id: agent_id.clone(),
                role,
                acquired_at: Utc::now(),
            },
        );
        Ok(EngineEvent::TrackLockChanged {
            project_id: self.project.id.clone(),
            track_id: track_id.to_string(),
            holder_agent_id: Some(agent_id),
            role: Some(role),
        })
    }

    pub fn release_track_lock(
        &mut self,
        track_id: &str,
        agent_id: &str,
    ) -> Result<EngineEvent, CoreError> {
        self.prune_expired_locks();
        if let Some(existing) = self.track_locks.get(track_id)
            && existing.holder_agent_id != agent_id
        {
            return Err(CoreError::TrackLocked {
                track_id: track_id.to_string(),
                holder: existing.holder_agent_id.clone(),
            });
        }
        self.track_locks.remove(track_id);
        Ok(EngineEvent::TrackLockChanged {
            project_id: self.project.id.clone(),
            track_id: track_id.to_string(),
            holder_agent_id: None,
            role: None,
        })
    }

    fn check_command_locks(
        &self,
        command: &TimelineCommand,
        meta: &CommandMeta,
    ) -> Result<(), CoreError> {
        match command {
            TimelineCommand::Batch { commands, .. } => {
                if commands.is_empty() {
                    return Err(CoreError::InvalidOperation(
                        "batch command must contain at least one sub-command".to_string(),
                    ));
                }
                if commands.len() > MAX_BATCH_COMMANDS {
                    return Err(CoreError::InvalidOperation(format!(
                        "batch command exceeds maximum of {MAX_BATCH_COMMANDS} sub-commands"
                    )));
                }
                for sub in commands {
                    if matches!(sub, TimelineCommand::Batch { .. }) {
                        return Err(CoreError::InvalidOperation(
                            "nested batch commands are not allowed".to_string(),
                        ));
                    }
                    if matches!(sub, TimelineCommand::UpdateMediaIntelligence { .. }) {
                        return Err(CoreError::InvalidOperation(
                            "update_media_intelligence cannot be inside a batch".to_string(),
                        ));
                    }
                    self.check_command_locks(sub, meta)?;
                }
                Ok(())
            }
            TimelineCommand::RemoveMedia { media_id } => {
                for track in &self.project.tracks {
                    let references_media = track.clips.iter().any(|c| {
                        matches!(
                            &c.payload,
                            ClipKind::Media { media_id: mid, .. } if mid == media_id
                        )
                    });
                    if !references_media {
                        continue;
                    }
                    if track.locked {
                        return Err(CoreError::TrackLocked {
                            track_id: track.id.clone(),
                            holder: "track_locked".to_string(),
                        });
                    }
                    if meta.role != AgentRole::User
                        && let Some(lock) = self.track_locks.get(&track.id)
                        && lock.holder_agent_id != meta.agent_id
                    {
                        return Err(CoreError::TrackLocked {
                            track_id: track.id.clone(),
                            holder: lock.holder_agent_id.clone(),
                        });
                    }
                }
                Ok(())
            }
            _ => {
                if let Some(track_id) = command.target_track_id() {
                    let track_is_locked = self
                        .project
                        .tracks
                        .iter()
                        .any(|t| t.id == track_id && t.locked);
                    if track_is_locked {
                        let allowed_user_unlock = meta.role == AgentRole::User
                            && matches!(command, TimelineCommand::SetTrackFlags { .. });
                        if !allowed_user_unlock {
                            return Err(CoreError::TrackLocked {
                                track_id: track_id.to_string(),
                                holder: "track_locked".to_string(),
                            });
                        }
                    }
                    if meta.role != AgentRole::User
                        && let Some(lock) = self.track_locks.get(track_id)
                        && lock.holder_agent_id != meta.agent_id
                    {
                        return Err(CoreError::TrackLocked {
                            track_id: track_id.to_string(),
                            holder: lock.holder_agent_id.clone(),
                        });
                    }
                }
                Ok(())
            }
        }
    }

    pub fn apply(
        &mut self,
        command: TimelineCommand,
        meta: CommandMeta,
    ) -> Result<(OpResult, EngineEvent), CoreError> {
        self.prune_expired_locks();
        self.check_command_locks(&command, &meta)?;

        let is_undoable = !matches!(command, TimelineCommand::UpdateMediaIntelligence { .. });
        let command_kind = command.kind_name().to_string();
        let base_revision = self.project.revision;
        let before = if is_undoable {
            Some(HistorySnapshot::from_project(&self.project))
        } else {
            None
        };
        let mut displaced_intel: HashMap<String, MediaIntelligenceManifest> = HashMap::new();
        let mut tracker = DeltaTracker::default();
        let (summary, ui_anchor) =
            match self.apply_inner(command, &mut displaced_intel, &mut tracker) {
                Ok(res) => res,
                Err(err) => {
                    if let Some(snapshot) = before {
                        let name = std::mem::take(&mut self.project.name);
                        let prompt = std::mem::take(&mut self.project.prompt);
                        let log = std::mem::take(&mut self.project.activity_log);
                        let mut live_intel: HashMap<String, MediaIntelligenceManifest> = self
                            .project
                            .media_pool
                            .drain(..)
                            .map(|m| (m.id, m.intelligence))
                            .collect();
                        for (id, intel) in displaced_intel {
                            live_intel.insert(id, intel);
                        }
                        self.project = snapshot.into_project(
                            name,
                            prompt,
                            log,
                            &mut live_intel,
                            &mut self.removed_media_intel,
                        );
                    }
                    return Err(err);
                }
            };

        for (id, intel) in displaced_intel {
            if self.project.media_pool.iter().any(|m| m.id == id) {
                self.removed_media_intel.remove(&id);
            } else {
                self.removed_media_intel.insert(id, intel);
            }
        }
        if !self.removed_media_intel.is_empty() {
            for asset in &self.project.media_pool {
                self.removed_media_intel.remove(&asset.id);
            }
        }

        self.project.revision += 1;
        self.project.updated_at = Utc::now();

        let activity_entry = OpLogEntry {
            revision: self.project.revision,
            timestamp: self.project.updated_at,
            agent_id: meta.agent_id.clone(),
            role: meta.role,
            command_kind: command_kind.clone(),
            summary: summary.clone(),
            ui_anchor: ui_anchor.clone(),
        };
        self.project.activity_log.push(activity_entry.clone());
        if self.project.activity_log.len() > 200 {
            let overflow = self.project.activity_log.len() - 200;
            self.project.activity_log.drain(0..overflow);
        }

        if let Some(snapshot) = before {
            self.undo_stack.push_back(HistoryEntry {
                snapshot,
                summary: summary.clone(),
            });
            let mut evicted = false;
            if self.undo_stack.len() > MAX_UNDO_ENTRIES {
                self.undo_stack.pop_front();
                evicted = true;
            }
            let cleared_redo = !self.redo_stack.is_empty();
            self.redo_stack.clear();
            if evicted || cleared_redo {
                self.prune_removed_media_intel();
            }
        }

        let result = OpResult {
            revision: self.project.revision,
            summary: summary.clone(),
            ui_anchor: ui_anchor.clone(),
        };

        let delta = tracker.into_delta(&self.project, base_revision, activity_entry);

        let event = EngineEvent::OpCommitted {
            project_id: self.project.id.clone(),
            revision: self.project.revision,
            agent_id: meta.agent_id,
            role: meta.role,
            command_kind,
            summary,
            ui_anchor,
            delta,
        };

        Ok((result, event))
    }

    pub fn undo(&mut self) -> Result<EngineEvent, CoreError> {
        let entry = self.undo_stack.pop_back().ok_or(CoreError::NothingToUndo)?;
        let current = HistorySnapshot::from_project(&self.project);
        self.redo_stack.push(HistoryEntry {
            snapshot: current,
            summary: entry.summary.clone(),
        });
        let next_rev = self.project.revision + 1;
        let name = std::mem::take(&mut self.project.name);
        let prompt = std::mem::take(&mut self.project.prompt);
        let log = std::mem::take(&mut self.project.activity_log);
        let mut live_intel: HashMap<String, MediaIntelligenceManifest> = self
            .project
            .media_pool
            .drain(..)
            .map(|m| (m.id, m.intelligence))
            .collect();
        self.project = entry.snapshot.into_project(
            name,
            prompt,
            log,
            &mut live_intel,
            &mut self.removed_media_intel,
        );
        for (id, intel) in live_intel {
            self.removed_media_intel.insert(id, intel);
        }
        self.project.revision = next_rev;
        self.project.updated_at = Utc::now();
        self.project.activity_log.push(OpLogEntry {
            revision: self.project.revision,
            timestamp: self.project.updated_at,
            agent_id: "user".to_string(),
            role: AgentRole::User,
            command_kind: "undo".to_string(),
            summary: format!("undo: {}", entry.summary),
            ui_anchor: "timeline".to_string(),
        });
        if self.project.activity_log.len() > 200 {
            let overflow = self.project.activity_log.len() - 200;
            self.project.activity_log.drain(0..overflow);
        }

        Ok(EngineEvent::ProjectReset {
            project_id: self.project.id.clone(),
            revision: self.project.revision,
            reason: format!("undo: {}", entry.summary),
            project: Arc::new(self.project.clone()),
        })
    }

    pub fn redo(&mut self) -> Result<EngineEvent, CoreError> {
        let entry = self.redo_stack.pop().ok_or(CoreError::NothingToRedo)?;
        let current = HistorySnapshot::from_project(&self.project);
        self.undo_stack.push_back(HistoryEntry {
            snapshot: current,
            summary: entry.summary.clone(),
        });
        let evicted = if self.undo_stack.len() > MAX_UNDO_ENTRIES {
            self.undo_stack.pop_front();
            true
        } else {
            false
        };
        let next_rev = self.project.revision + 1;
        let name = std::mem::take(&mut self.project.name);
        let prompt = std::mem::take(&mut self.project.prompt);
        let log = std::mem::take(&mut self.project.activity_log);
        let mut live_intel: HashMap<String, MediaIntelligenceManifest> = self
            .project
            .media_pool
            .drain(..)
            .map(|m| (m.id, m.intelligence))
            .collect();
        self.project = entry.snapshot.into_project(
            name,
            prompt,
            log,
            &mut live_intel,
            &mut self.removed_media_intel,
        );
        for (id, intel) in live_intel {
            self.removed_media_intel.insert(id, intel);
        }
        if evicted {
            self.prune_removed_media_intel();
        }
        self.project.revision = next_rev;
        self.project.updated_at = Utc::now();
        self.project.activity_log.push(OpLogEntry {
            revision: self.project.revision,
            timestamp: self.project.updated_at,
            agent_id: "user".to_string(),
            role: AgentRole::User,
            command_kind: "redo".to_string(),
            summary: format!("redo: {}", entry.summary),
            ui_anchor: "timeline".to_string(),
        });
        if self.project.activity_log.len() > 200 {
            let overflow = self.project.activity_log.len() - 200;
            self.project.activity_log.drain(0..overflow);
        }

        Ok(EngineEvent::ProjectReset {
            project_id: self.project.id.clone(),
            revision: self.project.revision,
            reason: format!("redo: {}", entry.summary),
            project: Arc::new(self.project.clone()),
        })
    }

    fn apply_inner(
        &mut self,
        command: TimelineCommand,
        displaced_intel: &mut HashMap<String, MediaIntelligenceManifest>,
        tracker: &mut DeltaTracker,
    ) -> Result<(String, String), CoreError> {
        match command {
            TimelineCommand::AddMedia { asset } => {
                if asset.id.trim().is_empty() {
                    return Err(CoreError::InvalidOperation(
                        "asset.id must not be empty".to_string(),
                    ));
                }
                validate_intelligence(&asset.intelligence)?;
                let label = asset.name.clone();
                let media_id = asset.id.clone();
                if let Some(existing) = self
                    .project
                    .media_pool
                    .iter_mut()
                    .find(|m| m.id == asset.id)
                {
                    let prev = std::mem::replace(existing, asset);
                    displaced_intel.entry(prev.id).or_insert(prev.intelligence);
                } else {
                    self.project.media_pool.push(asset);
                }
                tracker.upsert_media(&media_id);
                Ok((format!("added media '{label}'"), "media.pool".to_string()))
            }
            TimelineCommand::RemoveMedia { media_id } => {
                if media_id.trim().is_empty() {
                    return Err(CoreError::InvalidOperation(
                        "media_id must not be empty".to_string(),
                    ));
                }
                let idx = self
                    .project
                    .media_pool
                    .iter()
                    .position(|m| m.id == media_id)
                    .ok_or_else(|| CoreError::MediaNotFound(media_id.clone()))?;
                let removed = self.project.media_pool.remove(idx);
                displaced_intel
                    .entry(removed.id.clone())
                    .or_insert(removed.intelligence);
                tracker.remove_media(&media_id);
                let mut removed_clips = 0usize;
                for track in &mut self.project.tracks {
                    let before = track.clips.len();
                    track.clips.retain(|c| {
                        !matches!(
                            &c.payload,
                            ClipKind::Media { media_id: mid, .. } if mid == &media_id
                        )
                    });
                    let diff = before - track.clips.len();
                    if diff > 0 {
                        tracker.touch_track(&track.id);
                        removed_clips += diff;
                    }
                }
                let summary = if removed_clips > 0 {
                    format!(
                        "removed media '{}' and {} clip(s)",
                        removed.name, removed_clips
                    )
                } else {
                    format!("removed media '{}'", removed.name)
                };
                Ok((summary, "media.pool".to_string()))
            }
            TimelineCommand::UpdateMediaIntelligence {
                media_id,
                intelligence,
            } => {
                validate_intelligence(&intelligence)?;
                let asset = self
                    .project
                    .media_pool
                    .iter_mut()
                    .find(|m| m.id == media_id)
                    .ok_or_else(|| CoreError::MediaNotFound(media_id.clone()))?;
                asset.intelligence = intelligence;
                tracker.upsert_media(&media_id);
                Ok((
                    format!("analyzed '{}'", asset.name),
                    format!("media.pool.{media_id}"),
                ))
            }
            TimelineCommand::PlaceClip { track_id, clip } => {
                ensure_finite_span(clip.start_sec, clip.duration_sec, clip.source_in_sec)?;
                validate_transform(&clip.transform)?;
                validate_audio_settings(&clip.audio)?;
                if let Some(ref trans) = clip.transition_in {
                    validate_transition(trans)?;
                }
                if let Some(rate) = clip.playback_rate {
                    validate_playback_rate(rate)?;
                }
                match &clip.payload {
                    ClipKind::Caption { caption } => validate_caption_block(caption)?,
                    ClipKind::Grade { grade } => validate_color_grade(grade)?,
                    ClipKind::Gfx { gfx } => validate_gfx_instance(gfx)?,
                    ClipKind::Media { .. } => {}
                }
                if clip.id.trim().is_empty() {
                    return Err(CoreError::InvalidOperation(
                        "clip id must not be empty".to_string(),
                    ));
                }
                if !(clip.duration_sec > 0.0 && clip.start_sec >= 0.0 && clip.source_in_sec >= 0.0)
                {
                    return Err(CoreError::InvalidOperation(
                        "clip start_sec >= 0, source_in_sec >= 0, and duration_sec > 0 required"
                            .to_string(),
                    ));
                }
                let track = self
                    .project
                    .tracks
                    .iter_mut()
                    .find(|t| t.id == track_id)
                    .ok_or_else(|| CoreError::TrackNotFound(track_id.clone()))?;
                if track.clips.iter().any(|c| c.id == clip.id) {
                    return Err(CoreError::InvalidOperation(format!(
                        "duplicate clip id '{}'",
                        clip.id
                    )));
                }
                let label = clip.label.clone();
                track.clips.push(clip);
                track
                    .clips
                    .sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
                let track_code = track.code.clone();
                tracker.touch_track(&track_id);
                Ok((
                    format!("placed '{label}' on {track_code}"),
                    format!("timeline.track.{track_id}"),
                ))
            }
            TimelineCommand::SplitClip {
                track_id,
                clip_id,
                split_at_timeline_sec,
                right_clip_id,
            } => {
                ensure_finite(split_at_timeline_sec, "split_at_timeline_sec")?;
                if right_clip_id.trim().is_empty() || right_clip_id == clip_id {
                    return Err(CoreError::InvalidOperation(
                        "right_clip_id must be non-empty and distinct from clip_id".to_string(),
                    ));
                }
                let track = self
                    .project
                    .tracks
                    .iter_mut()
                    .find(|t| t.id == track_id)
                    .ok_or_else(|| CoreError::TrackNotFound(track_id.clone()))?;
                if track.clips.iter().any(|c| c.id == right_clip_id) {
                    return Err(CoreError::InvalidOperation(format!(
                        "duplicate right_clip_id '{right_clip_id}'"
                    )));
                }
                let idx = track
                    .clips
                    .iter()
                    .position(|c| c.id == clip_id)
                    .ok_or_else(|| CoreError::ClipNotFound(clip_id.clone()))?;
                let left = &mut track.clips[idx];
                ensure_finite_span(left.start_sec, left.duration_sec, left.source_in_sec)?;
                let clip_end = left.start_sec + left.duration_sec;
                if !(split_at_timeline_sec > left.start_sec && split_at_timeline_sec < clip_end) {
                    return Err(CoreError::InvalidOperation(
                        "split point must lie strictly inside clip bounds".to_string(),
                    ));
                }
                let left_duration = split_at_timeline_sec - left.start_sec;
                let right_duration = clip_end - split_at_timeline_sec;
                let rate = left.playback_rate.unwrap_or(1.0);
                let right_source_in = left.source_in_sec + left_duration * rate;
                ensure_finite_span(split_at_timeline_sec, right_duration, right_source_in)?;
                let mut right = left.clone();
                right.id = right_clip_id;
                right.start_sec = split_at_timeline_sec;
                right.duration_sec = right_duration;
                right.source_in_sec = right_source_in;
                right.transition_in = None;
                left.duration_sec = left_duration;

                if let (
                    ClipKind::Caption { caption: left_cap },
                    ClipKind::Caption { caption: right_cap },
                ) = (&mut left.payload, &mut right.payload)
                {
                    left_cap.words = left_cap
                        .words
                        .iter()
                        .filter(|w| w.start_sec < split_at_timeline_sec)
                        .cloned()
                        .map(|mut w| {
                            w.end_sec = w.end_sec.min(split_at_timeline_sec);
                            w
                        })
                        .collect();
                    right_cap.words = right_cap
                        .words
                        .iter()
                        .filter(|w| w.end_sec > split_at_timeline_sec)
                        .cloned()
                        .map(|mut w| {
                            w.start_sec = w.start_sec.max(split_at_timeline_sec);
                            w
                        })
                        .collect();
                }

                let label = left.label.clone();
                track.clips.insert(idx + 1, right);
                track
                    .clips
                    .sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
                tracker.touch_track(&track_id);
                Ok((
                    format!("split '{label}' at {split_at_timeline_sec:.2}s"),
                    format!("timeline.clip.{clip_id}"),
                ))
            }
            TimelineCommand::TrimClip {
                track_id,
                clip_id,
                new_start_sec,
                new_duration_sec,
                new_source_in_sec,
            } => {
                if let Some(s) = new_start_sec {
                    ensure_finite(s, "new_start_sec")?;
                    if s < 0.0 {
                        return Err(CoreError::InvalidOperation("start_sec < 0".to_string()));
                    }
                }
                if let Some(d) = new_duration_sec {
                    ensure_finite(d, "new_duration_sec")?;
                    if d <= 0.0 {
                        return Err(CoreError::InvalidOperation(
                            "duration_sec must be > 0".to_string(),
                        ));
                    }
                }
                if let Some(si) = new_source_in_sec {
                    ensure_finite(si, "new_source_in_sec")?;
                    if si < 0.0 {
                        return Err(CoreError::InvalidOperation("source_in_sec < 0".to_string()));
                    }
                }
                let track = self
                    .project
                    .tracks
                    .iter_mut()
                    .find(|t| t.id == track_id)
                    .ok_or_else(|| CoreError::TrackNotFound(track_id.clone()))?;
                let clip = track
                    .clips
                    .iter_mut()
                    .find(|c| c.id == clip_id)
                    .ok_or_else(|| CoreError::ClipNotFound(clip_id.clone()))?;
                let old_start = clip.start_sec;
                let eff_start = new_start_sec.unwrap_or(old_start);
                let eff_dur = new_duration_sec.unwrap_or(clip.duration_sec);
                let eff_src_in = new_source_in_sec.unwrap_or(clip.source_in_sec);
                ensure_finite_span(eff_start, eff_dur, eff_src_in)?;
                clip.start_sec = eff_start;
                clip.duration_sec = eff_dur;
                clip.source_in_sec = eff_src_in;
                let delta = eff_start - old_start;
                if delta.abs() > 1e-9
                    && let ClipKind::Caption { caption } = &mut clip.payload
                {
                    for w in &mut caption.words {
                        w.start_sec = (w.start_sec + delta).max(0.0);
                        w.end_sec = (w.end_sec + delta).max(w.start_sec);
                    }
                }
                let label = clip.label.clone();
                track
                    .clips
                    .sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
                tracker.touch_track(&track_id);
                Ok((
                    format!("trimmed '{label}'"),
                    format!("timeline.clip.{clip_id}"),
                ))
            }
            TimelineCommand::DeleteClip { track_id, clip_id } => {
                let track = self
                    .project
                    .tracks
                    .iter_mut()
                    .find(|t| t.id == track_id)
                    .ok_or_else(|| CoreError::TrackNotFound(track_id.clone()))?;
                let idx = track
                    .clips
                    .iter()
                    .position(|c| c.id == clip_id)
                    .ok_or_else(|| CoreError::ClipNotFound(clip_id.clone()))?;
                let removed = track.clips.remove(idx);
                let track_code = track.code.clone();
                tracker.touch_track(&track_id);
                Ok((
                    format!("deleted '{}' from {track_code}", removed.label),
                    format!("timeline.track.{track_id}"),
                ))
            }
            TimelineCommand::UpdateClipTransform {
                track_id,
                clip_id,
                transform,
            } => {
                validate_transform(&transform)?;
                let track = self
                    .project
                    .tracks
                    .iter_mut()
                    .find(|t| t.id == track_id)
                    .ok_or_else(|| CoreError::TrackNotFound(track_id.clone()))?;
                let clip = track
                    .clips
                    .iter_mut()
                    .find(|c| c.id == clip_id)
                    .ok_or_else(|| CoreError::ClipNotFound(clip_id.clone()))?;
                clip.transform = transform;
                let clip_label = clip.label.clone();
                tracker.touch_track(&track_id);
                Ok((
                    format!("updated transform on '{clip_label}'"),
                    "program.stage".to_string(),
                ))
            }
            TimelineCommand::SetClipTransition {
                track_id,
                clip_id,
                transition_in,
            } => {
                if let Some(ref spec) = transition_in {
                    validate_transition(spec)?;
                }
                let track = self
                    .project
                    .tracks
                    .iter_mut()
                    .find(|t| t.id == track_id)
                    .ok_or_else(|| CoreError::TrackNotFound(track_id.clone()))?;
                let clip = track
                    .clips
                    .iter_mut()
                    .find(|c| c.id == clip_id)
                    .ok_or_else(|| CoreError::ClipNotFound(clip_id.clone()))?;
                clip.transition_in = transition_in.clone();
                let summary = match transition_in {
                    Some(spec) => format!(
                        "set {:?} transition ({:.2}s) on '{}'",
                        spec.kind, spec.duration_sec, clip.label
                    ),
                    None => format!("cleared transition on '{}'", clip.label),
                };
                tracker.touch_track(&track_id);
                Ok((summary, format!("timeline.clip.{clip_id}")))
            }
            TimelineCommand::SetClipSpeed {
                track_id,
                clip_id,
                playback_rate,
                speed_ramp,
            } => {
                if let Some(rate) = playback_rate {
                    validate_playback_rate(rate)?;
                }
                let track = self
                    .project
                    .tracks
                    .iter_mut()
                    .find(|t| t.id == track_id)
                    .ok_or_else(|| CoreError::TrackNotFound(track_id.clone()))?;
                let clip = track
                    .clips
                    .iter_mut()
                    .find(|c| c.id == clip_id)
                    .ok_or_else(|| CoreError::ClipNotFound(clip_id.clone()))?;
                clip.playback_rate = playback_rate;
                clip.speed_ramp = speed_ramp;
                let summary = format!(
                    "set speed {:.2}x ({:?}) on '{}'",
                    playback_rate.unwrap_or(1.0),
                    speed_ramp,
                    clip.label
                );
                tracker.touch_track(&track_id);
                Ok((summary, format!("timeline.clip.{clip_id}")))
            }
            TimelineCommand::SetColorGrade {
                grade,
                track_id,
                clip_id,
            } => {
                validate_color_grade(&grade)?;
                match (track_id, clip_id) {
                    (Some(tid), Some(cid)) => {
                        let track = self
                            .project
                            .tracks
                            .iter_mut()
                            .find(|t| t.id == tid)
                            .ok_or_else(|| CoreError::TrackNotFound(tid.clone()))?;
                        let clip = track
                            .clips
                            .iter_mut()
                            .find(|c| c.id == cid)
                            .ok_or_else(|| CoreError::ClipNotFound(cid.clone()))?;
                        if !matches!(clip.payload, ClipKind::Grade { .. }) {
                            return Err(CoreError::InvalidOperation(format!(
                                "clip '{cid}' is not a Grade clip"
                            )));
                        }
                        clip.payload = ClipKind::Grade { grade };
                        tracker.touch_track(&tid);
                    }
                    (None, None) => {
                        self.project.active_grade = grade;
                        tracker.active_grade_changed = true;
                    }
                    _ => {
                        return Err(CoreError::InvalidOperation(
                            "SetColorGrade requires both track_id and clip_id, or neither"
                                .to_string(),
                        ));
                    }
                }
                Ok((
                    "updated color grade & LUT".to_string(),
                    "color.inspector".to_string(),
                ))
            }
            TimelineCommand::UpdateCaptionClip {
                track_id,
                clip_id,
                caption,
            } => {
                validate_caption_block(&caption)?;
                let track = self
                    .project
                    .tracks
                    .iter_mut()
                    .find(|t| t.id == track_id)
                    .ok_or_else(|| CoreError::TrackNotFound(track_id.clone()))?;
                let clip = track
                    .clips
                    .iter_mut()
                    .find(|c| c.id == clip_id)
                    .ok_or_else(|| CoreError::ClipNotFound(clip_id.clone()))?;
                if !matches!(clip.payload, ClipKind::Caption { .. }) {
                    return Err(CoreError::InvalidOperation(format!(
                        "clip '{clip_id}' is not a Caption clip"
                    )));
                }
                if !caption.words.is_empty() {
                    let preview: String = caption
                        .words
                        .iter()
                        .take(6)
                        .map(|w| w.text.as_str())
                        .collect::<Vec<_>>()
                        .join(" ");
                    let trimmed: String = preview.chars().take(48).collect();
                    if !trimmed.trim().is_empty() {
                        clip.label = trimmed;
                    }
                }
                clip.payload = ClipKind::Caption { caption };
                let clip_label = clip.label.clone();
                tracker.touch_track(&track_id);
                Ok((
                    format!("updated captions on '{clip_label}'"),
                    "captions.inspector".to_string(),
                ))
            }
            TimelineCommand::PlaceGfx {
                track_id,
                clip_id,
                label,
                start_sec,
                duration_sec,
                gfx,
            } => {
                ensure_finite_span(start_sec, duration_sec, 0.0)?;
                validate_gfx_instance(&gfx)?;
                if clip_id.trim().is_empty() || !(duration_sec > 0.0 && start_sec >= 0.0) {
                    return Err(CoreError::InvalidOperation(
                        "GFX clip_id non-empty, start_sec >= 0, and duration_sec > 0 required"
                            .to_string(),
                    ));
                }
                let track = self
                    .project
                    .tracks
                    .iter_mut()
                    .find(|t| t.id == track_id)
                    .ok_or_else(|| CoreError::TrackNotFound(track_id.clone()))?;
                if track.clips.iter().any(|c| c.id == clip_id) {
                    return Err(CoreError::InvalidOperation(format!(
                        "duplicate clip id '{clip_id}'"
                    )));
                }
                track.clips.push(Clip {
                    id: clip_id,
                    label: label.clone(),
                    start_sec,
                    duration_sec,
                    source_in_sec: 0.0,
                    transform: Transform2D::default(),
                    audio: AudioSettings::default(),
                    payload: ClipKind::Gfx { gfx },
                    transition_in: None,
                    playback_rate: None,
                    speed_ramp: None,
                });
                track
                    .clips
                    .sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
                let track_code = track.code.clone();
                tracker.touch_track(&track_id);
                Ok((
                    format!("placed GFX '{label}' on {track_code}"),
                    format!("timeline.track.{track_id}"),
                ))
            }
            TimelineCommand::UpdateGfxProps {
                track_id,
                clip_id,
                props,
            } => {
                let track = self
                    .project
                    .tracks
                    .iter_mut()
                    .find(|t| t.id == track_id)
                    .ok_or_else(|| CoreError::TrackNotFound(track_id.clone()))?;
                let clip = track
                    .clips
                    .iter_mut()
                    .find(|c| c.id == clip_id)
                    .ok_or_else(|| CoreError::ClipNotFound(clip_id.clone()))?;
                match &mut clip.payload {
                    ClipKind::Gfx { gfx } => {
                        gfx.props = props;
                    }
                    _ => {
                        return Err(CoreError::InvalidOperation(format!(
                            "clip '{clip_id}' is not a GFX clip"
                        )));
                    }
                }
                let clip_label = clip.label.clone();
                tracker.touch_track(&track_id);
                Ok((
                    format!("updated GFX props on '{clip_label}'"),
                    "program.stage".to_string(),
                ))
            }
            TimelineCommand::SetAudioSettings {
                track_id,
                clip_id,
                audio,
            } => {
                validate_audio_settings(&audio)?;
                let track = self
                    .project
                    .tracks
                    .iter_mut()
                    .find(|t| t.id == track_id)
                    .ok_or_else(|| CoreError::TrackNotFound(track_id.clone()))?;
                let clip = track
                    .clips
                    .iter_mut()
                    .find(|c| c.id == clip_id)
                    .ok_or_else(|| CoreError::ClipNotFound(clip_id.clone()))?;
                clip.audio = audio;
                let clip_label = clip.label.clone();
                tracker.touch_track(&track_id);
                Ok((
                    format!("updated audio mix on '{clip_label}'"),
                    "audio.mixer".to_string(),
                ))
            }
            TimelineCommand::SetTrackFlags {
                track_id,
                muted,
                solo,
                locked,
            } => {
                let track = self
                    .project
                    .tracks
                    .iter_mut()
                    .find(|t| t.id == track_id)
                    .ok_or_else(|| CoreError::TrackNotFound(track_id.clone()))?;
                if let Some(m) = muted {
                    track.muted = m;
                }
                if let Some(s) = solo {
                    track.solo = s;
                }
                if let Some(l) = locked {
                    track.locked = l;
                }
                let track_code = track.code.clone();
                tracker.touch_track(&track_id);
                Ok((
                    format!("updated flags on {track_code}"),
                    format!("timeline.track.{track_id}"),
                ))
            }
            TimelineCommand::SetBrandPlaybook { brand_playbook_id } => {
                if brand_playbook_id.trim().is_empty() {
                    return Err(CoreError::InvalidOperation(
                        "brand_playbook_id must not be empty".to_string(),
                    ));
                }
                self.project.brand_playbook_id = brand_playbook_id.clone();
                tracker.brand_playbook_changed = true;
                Ok((
                    format!("switched brand playbook to '{brand_playbook_id}'"),
                    "brand.playbook".to_string(),
                ))
            }
            TimelineCommand::SetCanvas { canvas } => {
                if !(16..=7680).contains(&canvas.width) || !(16..=7680).contains(&canvas.height) {
                    return Err(CoreError::InvalidOperation(
                        "canvas width/height must be between 16 and 7680".to_string(),
                    ));
                }
                if canvas.fps_num == 0 || canvas.fps_den == 0 {
                    return Err(CoreError::InvalidOperation(
                        "canvas fps_num and fps_den must be > 0".to_string(),
                    ));
                }
                let summary = format!(
                    "updated canvas to {}x{} ({:?})",
                    canvas.width, canvas.height, canvas.aspect_preset
                );
                self.project.canvas = canvas;
                tracker.canvas_changed = true;
                Ok((summary, "program.stage".to_string()))
            }
            TimelineCommand::UpdateMediaRole {
                media_id,
                role_hint,
            } => {
                let cleaned = role_hint.trim().to_string();
                if cleaned.is_empty() {
                    return Err(CoreError::InvalidOperation(
                        "role_hint must not be empty".to_string(),
                    ));
                }
                let asset = self
                    .project
                    .media_pool
                    .iter_mut()
                    .find(|m| m.id == media_id)
                    .ok_or_else(|| CoreError::MediaNotFound(media_id.clone()))?;
                asset.role_hint = cleaned.clone();
                let asset_name = asset.name.clone();
                tracker.upsert_media(&media_id);
                Ok((
                    format!("updated media role for '{asset_name}' to '{cleaned}'"),
                    format!("media.pool.{media_id}"),
                ))
            }
            TimelineCommand::Batch { commands, summary } => {
                let count = commands.len();
                let mut first_summary = String::new();
                let mut distinct_anchors: Vec<String> = Vec::new();
                for sub in commands {
                    let (sub_summary, sub_anchor) =
                        self.apply_inner(sub, displaced_intel, tracker)?;
                    if first_summary.is_empty() {
                        first_summary = sub_summary;
                    }
                    if !distinct_anchors.contains(&sub_anchor) {
                        distinct_anchors.push(sub_anchor);
                    }
                }
                let final_summary = summary
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| {
                        if count == 1 {
                            first_summary
                        } else {
                            format!("batch ({count} ops): {first_summary}")
                        }
                    });
                let final_anchor = if distinct_anchors.len() == 1 {
                    distinct_anchors.remove(0)
                } else {
                    "timeline".to_string()
                };
                Ok((final_summary, final_anchor))
            }
        }
    }
}

pub fn save_project_atomic(project: &Project, path: &Path) -> Result<(), CoreError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| CoreError::Persistence(e.to_string()))?;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("project.json");
    let tmp_path = path.with_file_name(format!(".{file_name}.{}.tmp", uuid::Uuid::new_v4()));
    let json =
        serde_json::to_string_pretty(project).map_err(|e| CoreError::Persistence(e.to_string()))?;
    {
        use std::io::Write;
        let mut file =
            fs::File::create(&tmp_path).map_err(|e| CoreError::Persistence(e.to_string()))?;
        if let Err(err) = file
            .write_all(json.as_bytes())
            .and_then(|_| file.sync_all())
        {
            let _ = fs::remove_file(&tmp_path);
            return Err(CoreError::Persistence(err.to_string()));
        }
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(CoreError::Persistence(err.to_string()));
    }
    Ok(())
}

pub fn load_project(path: &Path) -> Result<Project, CoreError> {
    let raw = fs::read_to_string(path).map_err(|e| CoreError::Persistence(e.to_string()))?;
    let mut project: Project =
        serde_json::from_str(&raw).map_err(|e| CoreError::Persistence(e.to_string()))?;
    project.ensure_canonical_tracks();
    Ok(project)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        AspectPreset, ColorGrade, MotionAssertion, RgbTriplet, SpeedRampPreset, TransitionKind,
    };

    fn sample_clip(id: &str, start: f64, duration: f64) -> Clip {
        Clip {
            id: id.to_string(),
            label: format!("Clip {id}"),
            start_sec: start,
            duration_sec: duration,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m1".to_string(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        }
    }

    #[test]
    fn default_project_has_eight_semantic_tracks() {
        let project = Project::new_default("ai_tools_reel_v1", AspectPreset::Vertical9x16);
        assert_eq!(project.tracks.len(), 8);
        let codes: Vec<&str> = project.tracks.iter().map(|t| t.code.as_str()).collect();
        assert_eq!(codes, vec!["T2", "T1", "G1", "V2", "V1", "FX", "A1", "A2"]);
        assert_eq!(project.tracks[0].id, "t2");
        assert_eq!(project.tracks[0].subtitle, "titles");
        assert_eq!(project.canvas.width, 1080);
        assert_eq!(project.canvas.height, 1920);
    }

    #[test]
    fn place_split_trim_and_undo_redo_cycle() {
        let mut engine =
            ProjectEngine::new(Project::new_default("test", AspectPreset::Vertical9x16));
        let meta = CommandMeta::default();

        engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "v1".to_string(),
                    clip: sample_clip("c1", 0.0, 10.0),
                },
                meta.clone(),
            )
            .expect("place clip");

        engine
            .apply(
                TimelineCommand::SplitClip {
                    track_id: "v1".to_string(),
                    clip_id: "c1".to_string(),
                    split_at_timeline_sec: 4.0,
                    right_clip_id: "c2".to_string(),
                },
                meta.clone(),
            )
            .expect("split clip");

        let v1 = engine
            .project()
            .tracks
            .iter()
            .find(|t| t.id == "v1")
            .unwrap();
        assert_eq!(v1.clips.len(), 2);
        assert!((v1.clips[0].duration_sec - 4.0).abs() < 1e-6);
        assert!((v1.clips[1].start_sec - 4.0).abs() < 1e-6);
        assert!((v1.clips[1].duration_sec - 6.0).abs() < 1e-6);
        assert!((v1.clips[1].source_in_sec - 4.0).abs() < 1e-6);

        engine.undo().expect("undo split");
        let v1_after_undo = engine
            .project()
            .tracks
            .iter()
            .find(|t| t.id == "v1")
            .unwrap();
        assert_eq!(v1_after_undo.clips.len(), 1);
        assert!((v1_after_undo.clips[0].duration_sec - 10.0).abs() < 1e-6);

        engine.redo().expect("redo split");
        let v1_after_redo = engine
            .project()
            .tracks
            .iter()
            .find(|t| t.id == "v1")
            .unwrap();
        assert_eq!(v1_after_redo.clips.len(), 2);
    }

    #[test]
    fn track_locks_block_competing_agents() {
        let mut engine = ProjectEngine::new(Project::new_default(
            "lock_test",
            AspectPreset::Vertical9x16,
        ));
        engine
            .acquire_track_lock("t1", "caps-01", AgentRole::Caps)
            .expect("acquire lock");

        let err = engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "t1".to_string(),
                    clip: sample_clip("bad", 0.0, 2.0),
                },
                CommandMeta {
                    agent_id: "razor-01".to_string(),
                    role: AgentRole::Razor,
                    reason: None,
                },
            )
            .unwrap_err();

        assert!(matches!(err, CoreError::TrackLocked { .. }));
    }

    #[test]
    fn color_grade_and_json_round_trip() {
        let mut engine = ProjectEngine::new(Project::new_default(
            "grade_test",
            AspectPreset::Landscape16x9,
        ));
        let grade = ColorGrade {
            gain: RgbTriplet {
                r: 0.12,
                g: 0.04,
                b: -0.05,
            },
            contrast: 1.15,
            saturation: 1.18,
            ..ColorGrade::default()
        };
        engine
            .apply(
                TimelineCommand::SetColorGrade {
                    grade: grade.clone(),
                    track_id: None,
                    clip_id: None,
                },
                CommandMeta {
                    agent_id: "grade-01".to_string(),
                    role: AgentRole::Grade,
                    reason: Some("boost skin warmth".to_string()),
                },
            )
            .expect("set grade");

        let json = serde_json::to_string(engine.project()).unwrap();
        let decoded: Project = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.active_grade, grade);
        assert_eq!(decoded.activity_log.len(), 1);
        assert_eq!(decoded.activity_log[0].agent_id, "grade-01");
    }

    #[test]
    fn update_gfx_props_and_brand_backwards_compat() {
        let mut engine =
            ProjectEngine::new(Project::new_default("gfx_test", AspectPreset::Vertical9x16));
        engine
            .apply(
                TimelineCommand::PlaceGfx {
                    track_id: "g1".to_string(),
                    clip_id: "g_1".to_string(),
                    label: "Stat Card".to_string(),
                    start_sec: 0.5,
                    duration_sec: 3.0,
                    gfx: crate::model::GfxInstance {
                        asset_id: Some("stat-card-solar".to_string()),
                        props: serde_json::json!({ "value": "10 HRS" }),
                        inline_html: None,
                        motion_assertions: Vec::new(),
                    },
                },
                CommandMeta {
                    agent_id: "gfx-01".to_string(),
                    role: AgentRole::Gfx,
                    reason: None,
                },
            )
            .expect("place gfx");

        engine
            .apply(
                TimelineCommand::UpdateGfxProps {
                    track_id: "g1".to_string(),
                    clip_id: "g_1".to_string(),
                    props: serde_json::json!({ "value": "15 HRS" }),
                },
                CommandMeta::default(),
            )
            .expect("update gfx props");

        let g1 = engine
            .project()
            .tracks
            .iter()
            .find(|t| t.id == "g1")
            .unwrap();
        match &g1.clips[0].payload {
            ClipKind::Gfx { gfx } => assert_eq!(gfx.props["value"], "15 HRS"),
            _ => panic!("expected gfx clip"),
        }
        assert_eq!(engine.project().activity_log.len(), 2);

        engine.undo().expect("undo gfx update");
        assert_eq!(engine.project().activity_log.len(), 3);
        assert_eq!(engine.project().activity_log[2].command_kind, "undo");
    }

    #[test]
    fn enforces_user_track_lock_and_isolates_media_intelligence_from_undo() {
        let mut engine = ProjectEngine::new(Project::new_default(
            "lock_and_undo",
            AspectPreset::Vertical9x16,
        ));
        engine
            .apply(
                TimelineCommand::AddMedia {
                    asset: crate::model::MediaAsset {
                        id: "m1".into(),
                        name: "clip.mp4".into(),
                        kind: crate::model::MediaKind::Video,
                        role_hint: "a_roll".into(),
                        path: "/tmp/clip.mp4".into(),
                        added_at: Utc::now(),
                        intelligence: crate::model::MediaIntelligenceManifest::default(),
                    },
                },
                CommandMeta::default(),
            )
            .expect("add media");

        engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "v1".into(),
                    clip: sample_clip("c1", 0.0, 2.0),
                },
                CommandMeta::default(),
            )
            .expect("place clip");
        engine.undo().expect("undo place");
        assert!(engine.can_redo());

        // Background intelligence update must NOT wipe redo_stack or enter undo_stack
        engine
            .apply(
                TimelineCommand::UpdateMediaIntelligence {
                    media_id: "m1".into(),
                    intelligence: crate::model::MediaIntelligenceManifest {
                        analyzed: true,
                        duration_sec: 2.0,
                        ..crate::model::MediaIntelligenceManifest::default()
                    },
                },
                CommandMeta::default(),
            )
            .expect("update intel");
        assert!(engine.can_redo());

        // UI track lock blocks mutations until unlocked
        engine
            .apply(
                TimelineCommand::SetTrackFlags {
                    track_id: "v1".into(),
                    muted: None,
                    solo: None,
                    locked: Some(true),
                },
                CommandMeta::default(),
            )
            .expect("lock v1");
        let err = engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "v1".into(),
                    clip: sample_clip("c2", 0.0, 1.0),
                },
                CommandMeta::default(),
            )
            .unwrap_err();
        assert!(matches!(err, CoreError::TrackLocked { .. }));

        // Non-User agents cannot unlock a user-locked track
        let agent_unlock = engine
            .apply(
                TimelineCommand::SetTrackFlags {
                    track_id: "v1".into(),
                    muted: None,
                    solo: None,
                    locked: Some(false),
                },
                CommandMeta {
                    agent_id: "razor-01".into(),
                    role: AgentRole::Razor,
                    reason: None,
                },
            )
            .unwrap_err();
        assert!(matches!(agent_unlock, CoreError::TrackLocked { .. }));

        // Undo & Redo preserve media_pool intelligence (transcript, peaks, proxy_path)
        engine
            .apply(
                TimelineCommand::SetTrackFlags {
                    track_id: "v1".into(),
                    muted: None,
                    solo: None,
                    locked: Some(false),
                },
                CommandMeta::default(),
            )
            .expect("user unlock");
        engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "v1".into(),
                    clip: sample_clip("c_undo_intel", 0.0, 1.5),
                },
                CommandMeta::default(),
            )
            .expect("place clip");
        engine
            .apply(
                TimelineCommand::UpdateMediaIntelligence {
                    media_id: "m1".into(),
                    intelligence: crate::model::MediaIntelligenceManifest {
                        analyzed: true,
                        duration_sec: 2.0,
                        proxy_path: Some("/tmp/proxy.mp4".into()),
                        transcript: vec![crate::model::TranscriptWord {
                            word: "Hello".into(),
                            start_sec: 0.1,
                            end_sec: 0.4,
                        }],
                        ..crate::model::MediaIntelligenceManifest::default()
                    },
                },
                CommandMeta::default(),
            )
            .expect("enrich intelligence");
        engine.undo().expect("undo clip");
        let m1 = engine
            .project()
            .media_pool
            .iter()
            .find(|m| m.id == "m1")
            .unwrap();
        assert_eq!(
            m1.intelligence.proxy_path.as_deref(),
            Some("/tmp/proxy.mp4")
        );
        assert_eq!(m1.intelligence.transcript.len(), 1);
    }

    #[test]
    fn rejects_nan_duplicate_ids_and_partitions_caption_split_and_clip_grade() {
        let mut engine = ProjectEngine::new(Project::new_default(
            "validation_test",
            AspectPreset::Vertical9x16,
        ));

        let mut bad_clip = sample_clip("c_nan", 0.0, 2.0);
        bad_clip.start_sec = f64::NAN;
        assert!(
            engine
                .apply(
                    TimelineCommand::PlaceClip {
                        track_id: "v1".into(),
                        clip: bad_clip,
                    },
                    CommandMeta::default(),
                )
                .is_err()
        );

        let cap_clip = Clip {
            id: "cap1".into(),
            label: "Captions".into(),
            start_sec: 0.0,
            duration_sec: 4.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Caption {
                caption: crate::model::CaptionBlock {
                    words: vec![
                        crate::model::CaptionWord {
                            text: "One".into(),
                            start_sec: 0.2,
                            end_sec: 1.0,
                        },
                        crate::model::CaptionWord {
                            text: "Two".into(),
                            start_sec: 2.5,
                            end_sec: 3.5,
                        },
                    ],
                    preset: crate::model::CaptionPreset::NeonGlow,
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
                CommandMeta::default(),
            )
            .expect("place cap");
        engine
            .apply(
                TimelineCommand::SplitClip {
                    track_id: "t1".into(),
                    clip_id: "cap1".into(),
                    split_at_timeline_sec: 2.0,
                    right_clip_id: "cap2".into(),
                },
                CommandMeta::default(),
            )
            .expect("split cap");

        let t1 = engine
            .project()
            .tracks
            .iter()
            .find(|t| t.id == "t1")
            .unwrap();
        match (&t1.clips[0].payload, &t1.clips[1].payload) {
            (ClipKind::Caption { caption: l }, ClipKind::Caption { caption: r }) => {
                assert_eq!(l.words.len(), 1);
                assert_eq!(l.words[0].text, "One");
                assert_eq!(r.words.len(), 1);
                assert_eq!(r.words[0].text, "Two");
            }
            _ => panic!("expected caption clips"),
        }

        // Clip-scoped grade must not overwrite global active_grade
        engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "fx".into(),
                    clip: Clip {
                        id: "fx1".into(),
                        label: "Warm".into(),
                        start_sec: 0.0,
                        duration_sec: 2.0,
                        source_in_sec: 0.0,
                        transform: Transform2D::default(),
                        audio: AudioSettings::default(),
                        payload: ClipKind::Grade {
                            grade: ColorGrade::default(),
                        },
                        transition_in: None,
                        playback_rate: None,
                        speed_ramp: None,
                    },
                },
                CommandMeta::default(),
            )
            .expect("place fx");
        let custom = ColorGrade {
            contrast: 1.4,
            ..ColorGrade::default()
        };
        engine
            .apply(
                TimelineCommand::SetColorGrade {
                    grade: custom.clone(),
                    track_id: Some("fx".into()),
                    clip_id: Some("fx1".into()),
                },
                CommandMeta::default(),
            )
            .expect("clip grade");
        assert!((engine.project().active_grade.contrast - 1.0).abs() < 1e-6);

        // SetColorGrade rejects partial (Some, None) tuples
        assert!(
            engine
                .apply(
                    TimelineCommand::SetColorGrade {
                        grade: custom.clone(),
                        track_id: Some("fx".into()),
                        clip_id: None,
                    },
                    CommandMeta::default(),
                )
                .is_err()
        );

        // SetColorGrade rejects non-Grade target clips (e.g., Media clip on v1)
        engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "v1".into(),
                    clip: sample_clip("v_media", 0.0, 2.0),
                },
                CommandMeta::default(),
            )
            .expect("place media clip");
        assert!(
            engine
                .apply(
                    TimelineCommand::SetColorGrade {
                        grade: custom.clone(),
                        track_id: Some("v1".into()),
                        clip_id: Some("v_media".into()),
                    },
                    CommandMeta::default(),
                )
                .is_err()
        );

        // Project-level SetColorGrade respects FX track lock
        engine
            .apply(
                TimelineCommand::SetTrackFlags {
                    track_id: "fx".into(),
                    muted: None,
                    solo: None,
                    locked: Some(true),
                },
                CommandMeta::default(),
            )
            .expect("lock fx");
        let fx_err = engine
            .apply(
                TimelineCommand::SetColorGrade {
                    grade: custom,
                    track_id: None,
                    clip_id: None,
                },
                CommandMeta {
                    agent_id: "grade-01".into(),
                    role: AgentRole::Grade,
                    reason: None,
                },
            )
            .unwrap_err();
        assert!(matches!(fx_err, CoreError::TrackLocked { .. }));
    }

    #[test]
    fn enforces_gfx_html_limit_non_empty_ids_float_overflow_and_remove_media() {
        let mut engine = ProjectEngine::new(Project::new_default(
            "hardening_test",
            AspectPreset::Vertical9x16,
        ));
        let meta = CommandMeta::default();

        // 1. Oversized inline_html rejected on PlaceGfx and PlaceClip
        let oversized = "x".repeat(MAX_GFX_HTML_BYTES + 1);
        assert!(
            engine
                .apply(
                    TimelineCommand::PlaceGfx {
                        track_id: "g1".into(),
                        clip_id: "g_big".into(),
                        label: "Too Big".into(),
                        start_sec: 0.0,
                        duration_sec: 2.0,
                        gfx: GfxInstance {
                            asset_id: None,
                            props: serde_json::json!({}),
                            inline_html: Some(oversized.clone()),
                            motion_assertions: Vec::new(),
                        },
                    },
                    meta.clone(),
                )
                .is_err()
        );
        let big_gfx_clip = Clip {
            id: "g_big_clip".into(),
            label: "Too Big Clip".into(),
            start_sec: 0.0,
            duration_sec: 2.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: None,
                    props: serde_json::json!({}),
                    inline_html: Some(oversized),
                    motion_assertions: Vec::new(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        };
        assert!(
            engine
                .apply(
                    TimelineCommand::PlaceClip {
                        track_id: "g1".into(),
                        clip: big_gfx_clip,
                    },
                    meta.clone(),
                )
                .is_err()
        );

        // 2. Empty / whitespace-only asset.id and brand_playbook_id rejected
        assert!(
            engine
                .apply(
                    TimelineCommand::AddMedia {
                        asset: crate::model::MediaAsset {
                            id: "   ".into(),
                            name: "bad.mp4".into(),
                            kind: crate::model::MediaKind::Video,
                            role_hint: "a_roll".into(),
                            path: "/tmp/bad.mp4".into(),
                            added_at: Utc::now(),
                            intelligence: MediaIntelligenceManifest::default(),
                        },
                    },
                    meta.clone(),
                )
                .is_err()
        );
        assert!(
            engine
                .apply(
                    TimelineCommand::SetBrandPlaybook {
                        brand_playbook_id: " \t ".into(),
                    },
                    meta.clone(),
                )
                .is_err()
        );

        // 3. Float sum overflow (f64::MAX + f64::MAX = inf) rejected
        assert!(
            engine
                .apply(
                    TimelineCommand::PlaceClip {
                        track_id: "v1".into(),
                        clip: sample_clip("c_ovf", f64::MAX, f64::MAX),
                    },
                    meta.clone(),
                )
                .is_err()
        );
        let mut src_ovf = sample_clip("c_src_ovf", 0.0, f64::MAX);
        src_ovf.source_in_sec = f64::MAX;
        assert!(
            engine
                .apply(
                    TimelineCommand::PlaceClip {
                        track_id: "v1".into(),
                        clip: src_ovf,
                    },
                    meta.clone(),
                )
                .is_err()
        );
        assert!(
            engine
                .apply(
                    TimelineCommand::PlaceGfx {
                        track_id: "g1".into(),
                        clip_id: "g_ovf".into(),
                        label: "Overflow".into(),
                        start_sec: f64::MAX,
                        duration_sec: f64::MAX,
                        gfx: GfxInstance {
                            asset_id: None,
                            props: serde_json::json!({}),
                            inline_html: None,
                            motion_assertions: Vec::new(),
                        },
                    },
                    meta.clone(),
                )
                .is_err()
        );

        // 4. RemoveMedia removes media asset and referencing clips atomically & supports undo
        engine
            .apply(
                TimelineCommand::AddMedia {
                    asset: crate::model::MediaAsset {
                        id: "m1".into(),
                        name: "draft.mp4".into(),
                        kind: crate::model::MediaKind::Video,
                        role_hint: "a_roll".into(),
                        path: "/tmp/draft.mp4".into(),
                        added_at: Utc::now(),
                        intelligence: MediaIntelligenceManifest::default(),
                    },
                },
                meta.clone(),
            )
            .expect("add m1");
        engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "v1".into(),
                    clip: sample_clip("c_ok", 0.0, 4.0),
                },
                meta.clone(),
            )
            .expect("place c_ok");
        assert!(
            engine
                .apply(
                    TimelineCommand::TrimClip {
                        track_id: "v1".into(),
                        clip_id: "c_ok".into(),
                        new_start_sec: Some(f64::MAX),
                        new_duration_sec: Some(f64::MAX),
                        new_source_in_sec: None,
                    },
                    meta.clone(),
                )
                .is_err()
        );

        let (res, _ev) = engine
            .apply(
                TimelineCommand::RemoveMedia {
                    media_id: "m1".into(),
                },
                meta.clone(),
            )
            .expect("remove media");
        assert_eq!(res.ui_anchor, "media.pool");
        assert!(engine.project().media_pool.is_empty());
        assert!(
            engine
                .project()
                .tracks
                .iter()
                .find(|t| t.id == "v1")
                .unwrap()
                .clips
                .is_empty()
        );

        engine.undo().expect("undo remove media");
        assert_eq!(engine.project().media_pool.len(), 1);
        assert_eq!(
            engine
                .project()
                .tracks
                .iter()
                .find(|t| t.id == "v1")
                .unwrap()
                .clips
                .len(),
            1
        );

        assert!(matches!(
            engine.apply(
                TimelineCommand::RemoveMedia {
                    media_id: "missing".into(),
                },
                meta,
            ),
            Err(CoreError::MediaNotFound(_))
        ));
    }

    #[test]
    fn batch_command_is_atomic_single_undo_and_checks_locks() {
        let mut engine = ProjectEngine::new(Project::new_default(
            "Batch Test",
            AspectPreset::Vertical9x16,
        ));
        let meta = CommandMeta::default();

        // Place 2 clips in 1 atomic batch
        let (res, _ev) = engine
            .apply(
                TimelineCommand::Batch {
                    commands: vec![
                        TimelineCommand::PlaceClip {
                            track_id: "v1".into(),
                            clip: sample_clip("b1", 0.0, 2.0),
                        },
                        TimelineCommand::PlaceClip {
                            track_id: "v1".into(),
                            clip: sample_clip("b2", 2.0, 3.0),
                        },
                    ],
                    summary: Some("placed 2 clips".into()),
                },
                meta.clone(),
            )
            .expect("batch place succeeds");
        assert_eq!(res.revision, 1);
        assert_eq!(res.summary, "placed 2 clips");
        assert_eq!(
            engine
                .project()
                .tracks
                .iter()
                .find(|t| t.id == "v1")
                .unwrap()
                .clips
                .len(),
            2
        );

        // Failing 2nd sub-command rolls back 1st sub-command completely
        let err = engine.apply(
            TimelineCommand::Batch {
                commands: vec![
                    TimelineCommand::DeleteClip {
                        track_id: "v1".into(),
                        clip_id: "b1".into(),
                    },
                    TimelineCommand::DeleteClip {
                        track_id: "v1".into(),
                        clip_id: "does-not-exist".into(),
                    },
                ],
                summary: None,
            },
            meta.clone(),
        );
        assert!(err.is_err());
        assert_eq!(engine.project().revision, 1);
        assert_eq!(
            engine
                .project()
                .tracks
                .iter()
                .find(|t| t.id == "v1")
                .unwrap()
                .clips
                .len(),
            2,
            "failed batch must roll back partial mutations"
        );

        // Locked track blocks batch touching it
        engine
            .apply(
                TimelineCommand::SetTrackFlags {
                    track_id: "v1".into(),
                    muted: None,
                    solo: None,
                    locked: Some(true),
                },
                meta.clone(),
            )
            .unwrap();
        let locked_err = engine.apply(
            TimelineCommand::Batch {
                commands: vec![TimelineCommand::DeleteClip {
                    track_id: "v1".into(),
                    clip_id: "b1".into(),
                }],
                summary: None,
            },
            meta.clone(),
        );
        assert!(matches!(locked_err, Err(CoreError::TrackLocked { .. })));

        // Unlock, batch move both clips, and undo in 1 step
        engine
            .apply(
                TimelineCommand::SetTrackFlags {
                    track_id: "v1".into(),
                    muted: None,
                    solo: None,
                    locked: Some(false),
                },
                meta.clone(),
            )
            .unwrap();
        engine
            .apply(
                TimelineCommand::Batch {
                    commands: vec![
                        TimelineCommand::TrimClip {
                            track_id: "v1".into(),
                            clip_id: "b1".into(),
                            new_start_sec: Some(1.0),
                            new_duration_sec: None,
                            new_source_in_sec: None,
                        },
                        TimelineCommand::TrimClip {
                            track_id: "v1".into(),
                            clip_id: "b2".into(),
                            new_start_sec: Some(3.0),
                            new_duration_sec: None,
                            new_source_in_sec: None,
                        },
                    ],
                    summary: Some("moved 2 clips".into()),
                },
                meta,
            )
            .expect("batch move succeeds");
        let v1_clips = &engine
            .project()
            .tracks
            .iter()
            .find(|t| t.id == "v1")
            .unwrap()
            .clips;
        assert!((v1_clips[0].start_sec - 1.0).abs() < 1e-6);
        assert!((v1_clips[1].start_sec - 3.0).abs() < 1e-6);

        engine.undo().expect("undo batch move");
        let v1_clips = &engine
            .project()
            .tracks
            .iter()
            .find(|t| t.id == "v1")
            .unwrap()
            .clips;
        assert!((v1_clips[0].start_sec - 0.0).abs() < 1e-6);
        assert!((v1_clips[1].start_sec - 2.0).abs() < 1e-6);
    }

    #[test]
    fn color_grade_brightness_defaults_zero_and_set_canvas_update_media_role_undo_cleanly() {
        let old_json = r#"{"lift":{"r":0,"g":0,"b":0},"gamma":{"r":0,"g":0,"b":0},"gain":{"r":0,"g":0,"b":0},"temp":0,"tint":0,"contrast":1,"saturation":1,"exposure":0,"lut_path":null,"lut_intensity":0.85}"#;
        let parsed: ColorGrade = serde_json::from_str(old_json).expect("backward compat serde");
        assert!((parsed.brightness - 0.0).abs() < 1e-9);

        let mut engine =
            ProjectEngine::new(Project::new_default("canvas", AspectPreset::Vertical9x16));
        let meta = CommandMeta::default();
        engine
            .apply(
                TimelineCommand::AddMedia {
                    asset: crate::model::MediaAsset {
                        id: "m1".into(),
                        name: "clip.mp4".into(),
                        kind: crate::model::MediaKind::Video,
                        role_hint: "a_roll".into(),
                        path: "/tmp/clip.mp4".into(),
                        added_at: chrono::Utc::now(),
                        intelligence: Default::default(),
                    },
                },
                meta.clone(),
            )
            .unwrap();

        engine
            .apply(
                TimelineCommand::SetCanvas {
                    canvas: crate::model::CanvasConfig::from_preset(AspectPreset::Landscape16x9),
                },
                meta.clone(),
            )
            .expect("set_canvas");
        assert_eq!(engine.project().canvas.width, 1920);
        assert_eq!(engine.project().canvas.height, 1080);

        engine
            .apply(
                TimelineCommand::UpdateMediaRole {
                    media_id: "m1".into(),
                    role_hint: "b_roll".into(),
                },
                meta,
            )
            .expect("update_media_role");
        assert_eq!(engine.project().media_pool[0].role_hint, "b_roll");

        engine.undo().unwrap();
        assert_eq!(engine.project().media_pool[0].role_hint, "a_roll");
        engine.undo().unwrap();
        assert_eq!(engine.project().canvas.width, 1080);
        assert_eq!(engine.project().canvas.height, 1920);
    }

    #[test]
    fn trim_clip_shifts_caption_word_timestamps_with_start_sec() {
        let mut engine =
            ProjectEngine::new(Project::new_default("cap_trim", AspectPreset::Vertical9x16));
        let meta = CommandMeta::default();
        let cap_clip = Clip {
            id: "c_cap".into(),
            label: "Hello world".into(),
            start_sec: 1.0,
            duration_sec: 2.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Caption {
                caption: crate::model::CaptionBlock {
                    words: vec![
                        crate::model::CaptionWord {
                            text: "Hello".into(),
                            start_sec: 1.1,
                            end_sec: 1.5,
                        },
                        crate::model::CaptionWord {
                            text: "world".into(),
                            start_sec: 1.6,
                            end_sec: 2.2,
                        },
                    ],
                    preset: crate::model::CaptionPreset::NeonGlow,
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

        engine
            .apply(
                TimelineCommand::TrimClip {
                    track_id: "t1".into(),
                    clip_id: "c_cap".into(),
                    new_start_sec: Some(3.5),
                    new_duration_sec: None,
                    new_source_in_sec: None,
                },
                meta,
            )
            .unwrap();

        let t1 = engine
            .project()
            .tracks
            .iter()
            .find(|t| t.id == "t1")
            .unwrap();
        let ClipKind::Caption { caption } = &t1.clips[0].payload else {
            panic!("expected caption");
        };
        assert!((caption.words[0].start_sec - 3.6).abs() < 1e-6);
        assert!((caption.words[0].end_sec - 4.0).abs() < 1e-6);
        assert!((caption.words[1].start_sec - 4.1).abs() < 1e-6);
        assert!((caption.words[1].end_sec - 4.7).abs() < 1e-6);
    }

    #[test]
    fn set_clip_transition_validates_and_undoes() {
        let mut engine =
            ProjectEngine::new(Project::new_default("trans", AspectPreset::Vertical9x16));
        let meta = CommandMeta::default();
        engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "v1".into(),
                    clip: sample_clip("c1", 0.0, 4.0),
                },
                meta.clone(),
            )
            .unwrap();

        // Reject out-of-range duration
        assert!(
            engine
                .apply(
                    TimelineCommand::SetClipTransition {
                        track_id: "v1".into(),
                        clip_id: "c1".into(),
                        transition_in: Some(TransitionSpec {
                            kind: TransitionKind::Crossfade,
                            duration_sec: 0.01,
                        }),
                    },
                    meta.clone(),
                )
                .is_err()
        );

        engine
            .apply(
                TimelineCommand::SetClipTransition {
                    track_id: "v1".into(),
                    clip_id: "c1".into(),
                    transition_in: Some(TransitionSpec {
                        kind: TransitionKind::WipeLeft,
                        duration_sec: 0.5,
                    }),
                },
                meta.clone(),
            )
            .unwrap();

        let v1 = engine
            .project()
            .tracks
            .iter()
            .find(|t| t.id == "v1")
            .unwrap();
        assert_eq!(
            v1.clips[0].transition_in,
            Some(TransitionSpec {
                kind: TransitionKind::WipeLeft,
                duration_sec: 0.5,
            })
        );

        engine.undo().unwrap();
        let v1 = engine
            .project()
            .tracks
            .iter()
            .find(|t| t.id == "v1")
            .unwrap();
        assert_eq!(v1.clips[0].transition_in, None);
    }

    #[test]
    fn set_clip_speed_validates_and_applies() {
        let mut engine =
            ProjectEngine::new(Project::new_default("speed", AspectPreset::Vertical9x16));
        let meta = CommandMeta::default();
        engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "v1".into(),
                    clip: sample_clip("c1", 0.0, 4.0),
                },
                meta.clone(),
            )
            .unwrap();

        assert!(
            engine
                .apply(
                    TimelineCommand::SetClipSpeed {
                        track_id: "v1".into(),
                        clip_id: "c1".into(),
                        playback_rate: Some(5.0),
                        speed_ramp: None,
                    },
                    meta.clone(),
                )
                .is_err()
        );

        engine
            .apply(
                TimelineCommand::SetClipSpeed {
                    track_id: "v1".into(),
                    clip_id: "c1".into(),
                    playback_rate: Some(1.5),
                    speed_ramp: Some(SpeedRampPreset::EaseIn),
                },
                meta,
            )
            .unwrap();

        let v1 = engine
            .project()
            .tracks
            .iter()
            .find(|t| t.id == "v1")
            .unwrap();
        assert_eq!(v1.clips[0].playback_rate, Some(1.5));
        assert_eq!(v1.clips[0].speed_ramp, Some(SpeedRampPreset::EaseIn));
    }

    #[test]
    fn color_grade_validates_vignette_and_grain() {
        let mut engine =
            ProjectEngine::new(Project::new_default("grade", AspectPreset::Vertical9x16));
        let meta = CommandMeta::default();
        let bad = ColorGrade {
            vignette: 1.5,
            ..ColorGrade::default()
        };
        assert!(
            engine
                .apply(
                    TimelineCommand::SetColorGrade {
                        grade: bad,
                        track_id: None,
                        clip_id: None,
                    },
                    meta.clone(),
                )
                .is_err()
        );

        let good = ColorGrade {
            vignette: 0.35,
            grain: 0.2,
            look_preset: Some("solar-warm".to_string()),
            ..ColorGrade::default()
        };
        engine
            .apply(
                TimelineCommand::SetColorGrade {
                    grade: good,
                    track_id: None,
                    clip_id: None,
                },
                meta,
            )
            .unwrap();
        assert_eq!(engine.project().active_grade.vignette, 0.35);
        assert_eq!(engine.project().active_grade.grain, 0.2);
        assert_eq!(
            engine.project().active_grade.look_preset.as_deref(),
            Some("solar-warm")
        );
    }

    #[test]
    fn color_grade_rejects_non_finite_brightness() {
        let mut engine =
            ProjectEngine::new(Project::new_default("bright", AspectPreset::Vertical9x16));
        let meta = CommandMeta::default();
        for bad_val in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let bad = ColorGrade {
                brightness: bad_val,
                ..ColorGrade::default()
            };
            assert!(
                engine
                    .apply(
                        TimelineCommand::SetColorGrade {
                            grade: bad,
                            track_id: None,
                            clip_id: None,
                        },
                        meta.clone(),
                    )
                    .is_err()
            );
        }
    }

    #[test]
    fn gfx_validates_motion_assertions() {
        let mut engine =
            ProjectEngine::new(Project::new_default("gfx-ma", AspectPreset::Vertical9x16));
        let meta = CommandMeta::default();

        let bad_cases = vec![
            MotionAssertion {
                selector: "   ".to_string(),
                min_opacity: Some(0.9),
                visible_at_sec: Some(0.5),
                no_overflow: true,
            },
            MotionAssertion {
                selector: ".headline".to_string(),
                min_opacity: Some(1.5),
                visible_at_sec: Some(0.5),
                no_overflow: false,
            },
            MotionAssertion {
                selector: ".headline".to_string(),
                min_opacity: Some(f64::NAN),
                visible_at_sec: Some(0.5),
                no_overflow: false,
            },
            MotionAssertion {
                selector: ".headline".to_string(),
                min_opacity: Some(0.8),
                visible_at_sec: Some(-0.1),
                no_overflow: false,
            },
            MotionAssertion {
                selector: ".headline".to_string(),
                min_opacity: Some(0.8),
                visible_at_sec: Some(f64::INFINITY),
                no_overflow: false,
            },
        ];

        for (i, assertion) in bad_cases.into_iter().enumerate() {
            let res = engine.apply(
                TimelineCommand::PlaceGfx {
                    track_id: "g1".to_string(),
                    clip_id: format!("bad-{i}"),
                    label: "Bad GFX".to_string(),
                    start_sec: 0.0,
                    duration_sec: 2.0,
                    gfx: GfxInstance {
                        asset_id: None,
                        props: serde_json::json!({}),
                        inline_html: Some("<div class=\"clip\"></div>".to_string()),
                        motion_assertions: vec![assertion],
                    },
                },
                meta.clone(),
            );
            assert!(res.is_err(), "expected case {i} to fail validation");
        }

        engine
            .apply(
                TimelineCommand::PlaceGfx {
                    track_id: "g1".to_string(),
                    clip_id: "good-gfx".to_string(),
                    label: "Good GFX".to_string(),
                    start_sec: 0.0,
                    duration_sec: 2.0,
                    gfx: GfxInstance {
                        asset_id: None,
                        props: serde_json::json!({}),
                        inline_html: Some("<div class=\"clip\"></div>".to_string()),
                        motion_assertions: vec![MotionAssertion {
                            selector: ".headline".to_string(),
                            min_opacity: Some(0.95),
                            visible_at_sec: Some(0.5),
                            no_overflow: true,
                        }],
                    },
                },
                meta,
            )
            .unwrap();
        let g1 = engine
            .project()
            .tracks
            .iter()
            .find(|t| t.id == "g1")
            .unwrap();
        let ClipKind::Gfx { gfx } = &g1.clips[0].payload else {
            panic!("expected Gfx payload");
        };
        assert_eq!(gfx.motion_assertions.len(), 1);
        assert_eq!(gfx.motion_assertions[0].selector, ".headline");
    }

    #[test]
    fn split_clip_scales_right_source_in_by_playback_rate() {
        let mut engine = ProjectEngine::new(Project::new_default(
            "split-rate",
            AspectPreset::Vertical9x16,
        ));
        let meta = CommandMeta::default();
        let clip = Clip {
            id: "c1".to_string(),
            label: "Fast Clip".to_string(),
            start_sec: 1.0,
            duration_sec: 4.0,
            source_in_sec: 2.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m1".to_string(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: Some(2.0),
            speed_ramp: None,
        };
        engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "v1".to_string(),
                    clip,
                },
                meta.clone(),
            )
            .unwrap();

        // Split 1.5s into the 4.0s clip (timeline t=2.5s): at 2.0x playback, 3.0s of source elapsed.
        engine
            .apply(
                TimelineCommand::SplitClip {
                    track_id: "v1".to_string(),
                    clip_id: "c1".to_string(),
                    split_at_timeline_sec: 2.5,
                    right_clip_id: "c2".to_string(),
                },
                meta.clone(),
            )
            .unwrap();

        let v1 = engine
            .project()
            .tracks
            .iter()
            .find(|t| t.id == "v1")
            .unwrap();
        let left = v1.clips.iter().find(|c| c.id == "c1").unwrap();
        let right = v1.clips.iter().find(|c| c.id == "c2").unwrap();
        assert!((left.duration_sec - 1.5).abs() < 1e-9);
        assert!((right.duration_sec - 2.5).abs() < 1e-9);
        assert!((right.source_in_sec - (2.0 + 1.5 * 2.0)).abs() < 1e-9);
        assert_eq!(right.playback_rate, Some(2.0));

        // Now split the right clip at 0.5x playback rate
        engine
            .apply(
                TimelineCommand::SetClipSpeed {
                    track_id: "v1".to_string(),
                    clip_id: "c2".to_string(),
                    playback_rate: Some(0.5),
                    speed_ramp: None,
                },
                meta.clone(),
            )
            .unwrap();
        engine
            .apply(
                TimelineCommand::SplitClip {
                    track_id: "v1".to_string(),
                    clip_id: "c2".to_string(),
                    split_at_timeline_sec: 3.5,
                    right_clip_id: "c3".to_string(),
                },
                meta,
            )
            .unwrap();
        let v1 = engine
            .project()
            .tracks
            .iter()
            .find(|t| t.id == "v1")
            .unwrap();
        let c3 = v1.clips.iter().find(|c| c.id == "c3").unwrap();
        // c2 started at 2.5 with source_in 5.0; split at 3.5 => 1.0s * 0.5 = 0.5s source elapsed => 5.5
        assert!((c3.source_in_sec - 5.5).abs() < 1e-9);
    }

    #[test]
    fn load_project_backfills_missing_t2_track() {
        let mut legacy = Project::new_default("legacy_7_track", AspectPreset::Vertical9x16);
        legacy.tracks.retain(|t| t.id != "t2");
        assert_eq!(legacy.tracks.len(), 7);
        let legacy_codes: Vec<&str> = legacy.tracks.iter().map(|t| t.code.as_str()).collect();
        assert_eq!(legacy_codes, vec!["T1", "G1", "V2", "V1", "FX", "A1", "A2"]);

        let tmp_path = std::env::temp_dir().join(format!(
            "solaris_legacy_7_track_{}.json",
            uuid::Uuid::new_v4()
        ));
        save_project_atomic(&legacy, &tmp_path).expect("write legacy 7-track project");

        let mut loaded = load_project(&tmp_path).expect("load_project backfills t2");
        let _ = fs::remove_file(&tmp_path);

        assert_eq!(loaded.tracks.len(), 8);
        let codes: Vec<&str> = loaded.tracks.iter().map(|t| t.code.as_str()).collect();
        assert_eq!(codes, vec!["T2", "T1", "G1", "V2", "V1", "FX", "A1", "A2"]);
        assert_eq!(loaded.tracks[0].id, "t2");
        assert_eq!(loaded.tracks[0].name, "TEXT");
        assert_eq!(loaded.tracks[0].subtitle, "titles");
        assert_eq!(loaded.tracks[0].kind, crate::model::TrackKind::Text);
        assert!(!loaded.ensure_canonical_tracks());

        let mut no_t1 = Project::new_default("no_t1", AspectPreset::Vertical9x16);
        no_t1.tracks.retain(|t| t.id != "t2" && t.id != "t1");
        assert!(no_t1.ensure_canonical_tracks());
        assert_eq!(no_t1.tracks[0].id, "t2");
    }

    #[test]
    fn t2_track_supports_captions_and_gfx_titles() {
        let mut engine =
            ProjectEngine::new(Project::new_default("t2_test", AspectPreset::Vertical9x16));
        let meta = CommandMeta::default();

        let cap_clip = Clip {
            id: "t2_cap1".to_string(),
            label: "One Two".to_string(),
            start_sec: 0.0,
            duration_sec: 4.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Caption {
                caption: crate::model::CaptionBlock {
                    words: vec![
                        crate::model::CaptionWord {
                            text: "One".to_string(),
                            start_sec: 0.2,
                            end_sec: 1.0,
                        },
                        crate::model::CaptionWord {
                            text: "Two".to_string(),
                            start_sec: 2.5,
                            end_sec: 3.5,
                        },
                    ],
                    preset: crate::model::CaptionPreset::NeonGlow,
                    font_family: "Sora".to_string(),
                    highlight_color: "#F7B733".to_string(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        };
        engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "t2".to_string(),
                    clip: cap_clip,
                },
                meta.clone(),
            )
            .expect("place caption on t2");

        engine
            .apply(
                TimelineCommand::SplitClip {
                    track_id: "t2".to_string(),
                    clip_id: "t2_cap1".to_string(),
                    split_at_timeline_sec: 2.0,
                    right_clip_id: "t2_cap2".to_string(),
                },
                meta.clone(),
            )
            .expect("split caption on t2");

        engine
            .apply(
                TimelineCommand::UpdateCaptionClip {
                    track_id: "t2".to_string(),
                    clip_id: "t2_cap2".to_string(),
                    caption: crate::model::CaptionBlock {
                        words: vec![crate::model::CaptionWord {
                            text: "Updated".to_string(),
                            start_sec: 2.2,
                            end_sec: 3.6,
                        }],
                        preset: crate::model::CaptionPreset::Minimal,
                        font_family: "Sora".to_string(),
                        highlight_color: "#F05A00".to_string(),
                    },
                },
                meta.clone(),
            )
            .expect("update caption on t2");

        engine
            .apply(
                TimelineCommand::PlaceGfx {
                    track_id: "t2".to_string(),
                    clip_id: "t2_title1".to_string(),
                    label: "Title Card".to_string(),
                    start_sec: 4.5,
                    duration_sec: 3.0,
                    gfx: GfxInstance {
                        asset_id: None,
                        props: serde_json::json!({ "headline": "CHAPTER 1" }),
                        inline_html: Some(
                            "<div class=\"clip\"><h1>CHAPTER 1</h1></div>".to_string(),
                        ),
                        motion_assertions: Vec::new(),
                    },
                },
                meta.clone(),
            )
            .expect("place gfx title on t2");

        engine
            .apply(
                TimelineCommand::SplitClip {
                    track_id: "t2".to_string(),
                    clip_id: "t2_title1".to_string(),
                    split_at_timeline_sec: 6.0,
                    right_clip_id: "t2_title2".to_string(),
                },
                meta,
            )
            .expect("split gfx title on t2");

        let t2 = engine
            .project()
            .tracks
            .iter()
            .find(|t| t.id == "t2")
            .expect("t2 track exists");
        assert_eq!(t2.clips.len(), 4);
        match (
            &t2.clips[0].payload,
            &t2.clips[1].payload,
            &t2.clips[2].payload,
            &t2.clips[3].payload,
        ) {
            (
                ClipKind::Caption { caption: left },
                ClipKind::Caption { caption: right },
                ClipKind::Gfx { .. },
                ClipKind::Gfx { .. },
            ) => {
                assert_eq!(left.words.len(), 1);
                assert_eq!(left.words[0].text, "One");
                assert_eq!(right.words.len(), 1);
                assert_eq!(right.words[0].text, "Updated");
                assert_eq!(right.preset, crate::model::CaptionPreset::Minimal);
            }
            _ => panic!("expected 2 caption clips and 2 gfx clips on t2"),
        }
    }

    #[test]
    fn arc_event_and_atomic_save_json_schema_matches_boxed_wire_format() {
        #[derive(Serialize)]
        #[serde(tag = "event", rename_all = "snake_case")]
        enum LegacyEvent {
            ProjectReset {
                project_id: String,
                revision: u64,
                reason: String,
                project: Box<Project>,
            },
        }

        let mut engine = ProjectEngine::new(Project::new_default(
            "wire_test",
            AspectPreset::Vertical9x16,
        ));
        let (op_res, op_event) = engine
            .apply(
                TimelineCommand::SetBrandPlaybook {
                    brand_playbook_id: "brand-x".to_string(),
                },
                CommandMeta::default(),
            )
            .expect("apply");

        let op_json: serde_json::Value =
            serde_json::to_value(&op_event).expect("serialize op_event");
        assert_eq!(op_json["event"], "op_committed");
        assert_eq!(op_json["delta"]["brand_playbook_id"], "brand-x");
        assert!(op_json.get("project").is_none());

        let reset_event = engine.undo().expect("undo");
        let legacy_reset = LegacyEvent::ProjectReset {
            project_id: engine.project().id.clone(),
            revision: engine.project().revision,
            reason: format!("undo: {}", op_res.summary),
            project: Box::new(engine.project().clone()),
        };
        assert_eq!(
            serde_json::to_string(&reset_event).unwrap(),
            serde_json::to_string(&legacy_reset).unwrap()
        );

        let tmp_path =
            std::env::temp_dir().join(format!("solaris_wire_atomic_{}.json", uuid::Uuid::new_v4()));
        save_project_atomic(engine.project(), &tmp_path).expect("save_project_atomic");
        let saved_bytes = fs::read_to_string(&tmp_path).expect("read saved file");
        let _ = fs::remove_file(&tmp_path);
        assert_eq!(
            saved_bytes,
            serde_json::to_string_pretty(engine.project()).unwrap()
        );
    }

    #[test]
    fn undo_redo_restores_removed_media_intel_and_preserves_live_updates() {
        let mut engine = ProjectEngine::new(Project::new_default(
            "intel_undo",
            AspectPreset::Landscape16x9,
        ));
        let meta = CommandMeta::default();

        let asset1 = MediaAsset {
            id: "m1".to_string(),
            name: "a_roll.mp4".to_string(),
            kind: MediaKind::Video,
            role_hint: "a_roll".to_string(),
            path: "/tmp/a_roll.mp4".to_string(),
            added_at: Utc::now(),
            intelligence: MediaIntelligenceManifest::default(),
        };
        let asset2 = MediaAsset {
            id: "m2".to_string(),
            name: "b_roll.mp4".to_string(),
            kind: MediaKind::Video,
            role_hint: "b_roll".to_string(),
            path: "/tmp/b_roll.mp4".to_string(),
            added_at: Utc::now(),
            intelligence: MediaIntelligenceManifest::default(),
        };
        engine
            .apply(
                TimelineCommand::Batch {
                    commands: vec![
                        TimelineCommand::AddMedia { asset: asset1 },
                        TimelineCommand::AddMedia { asset: asset2 },
                    ],
                    summary: Some("import 2 assets".to_string()),
                },
                meta.clone(),
            )
            .expect("batch add");

        let intel1 = MediaIntelligenceManifest {
            analyzed: true,
            duration_sec: 12.5,
            waveform_peaks: vec![0.1, 0.5, 0.9],
            transcript: vec![crate::model::TranscriptWord {
                word: "hello".to_string(),
                start_sec: 0.0,
                end_sec: 0.4,
            }],
            has_audio: true,
            ..Default::default()
        };
        engine
            .apply(
                TimelineCommand::UpdateMediaIntelligence {
                    media_id: "m1".to_string(),
                    intelligence: intel1.clone(),
                },
                meta.clone(),
            )
            .expect("analyze m1");

        // Remove m1: its intelligence should move into removed_media_intel
        engine
            .apply(
                TimelineCommand::RemoveMedia {
                    media_id: "m1".to_string(),
                },
                meta.clone(),
            )
            .expect("remove m1");
        assert_eq!(engine.project().media_pool.len(), 1);
        assert_eq!(engine.removed_media_intel.get("m1"), Some(&intel1));

        // Update m2 intelligence after m1 was removed
        let intel2 = MediaIntelligenceManifest {
            analyzed: true,
            duration_sec: 8.0,
            waveform_peaks: vec![0.2, 0.8],
            has_audio: true,
            ..Default::default()
        };
        engine
            .apply(
                TimelineCommand::UpdateMediaIntelligence {
                    media_id: "m2".to_string(),
                    intelligence: intel2.clone(),
                },
                meta,
            )
            .expect("analyze m2");

        // Undo RemoveMedia: m1 returns with exact intel1, m2 keeps live intel2
        engine.undo().expect("undo remove m1");
        assert_eq!(engine.project().media_pool.len(), 2);
        let m1 = engine
            .project()
            .media_pool
            .iter()
            .find(|m| m.id == "m1")
            .unwrap();
        let m2 = engine
            .project()
            .media_pool
            .iter()
            .find(|m| m.id == "m2")
            .unwrap();
        assert_eq!(m1.intelligence, intel1);
        assert_eq!(m2.intelligence, intel2);
        assert!(!engine.removed_media_intel.contains_key("m1"));

        // Redo RemoveMedia: m1 is removed again and cached in removed_media_intel, m2 keeps intel2
        engine.redo().expect("redo remove m1");
        assert_eq!(engine.project().media_pool.len(), 1);
        assert_eq!(engine.removed_media_intel.get("m1"), Some(&intel1));
        assert_eq!(engine.project().media_pool[0].intelligence, intel2);

        // Undo RemoveMedia and then Undo Batch AddMedia -> Redo Batch AddMedia
        engine.undo().expect("undo remove m1 again");
        engine.undo().expect("undo batch add");
        assert!(engine.project().media_pool.is_empty());
        assert_eq!(engine.removed_media_intel.get("m1"), Some(&intel1));
        assert_eq!(engine.removed_media_intel.get("m2"), Some(&intel2));

        engine.redo().expect("redo batch add");
        assert_eq!(engine.project().media_pool.len(), 2);
        assert_eq!(
            engine
                .project()
                .media_pool
                .iter()
                .find(|m| m.id == "m1")
                .unwrap()
                .intelligence,
            intel1
        );
        assert_eq!(
            engine
                .project()
                .media_pool
                .iter()
                .find(|m| m.id == "m2")
                .unwrap()
                .intelligence,
            intel2
        );
    }

    #[test]
    fn batch_rollback_on_error_restores_removed_and_overwritten_media_intelligence() {
        let mut engine = ProjectEngine::new(Project::new_default(
            "batch_rollback",
            AspectPreset::Landscape16x9,
        ));
        let meta = CommandMeta::default();

        let intel1 = MediaIntelligenceManifest {
            analyzed: true,
            duration_sec: 5.0,
            waveform_peaks: vec![0.3, 0.6],
            ..Default::default()
        };
        let intel2 = MediaIntelligenceManifest {
            analyzed: true,
            duration_sec: 7.0,
            waveform_peaks: vec![0.4, 0.7],
            ..Default::default()
        };

        engine
            .apply(
                TimelineCommand::Batch {
                    commands: vec![
                        TimelineCommand::AddMedia {
                            asset: MediaAsset {
                                id: "m1".to_string(),
                                name: "one.mp4".to_string(),
                                kind: MediaKind::Video,
                                role_hint: "a_roll".to_string(),
                                path: "/tmp/one.mp4".to_string(),
                                added_at: Utc::now(),
                                intelligence: intel1.clone(),
                            },
                        },
                        TimelineCommand::AddMedia {
                            asset: MediaAsset {
                                id: "m2".to_string(),
                                name: "two.mp4".to_string(),
                                kind: MediaKind::Video,
                                role_hint: "b_roll".to_string(),
                                path: "/tmp/two.mp4".to_string(),
                                added_at: Utc::now(),
                                intelligence: intel2.clone(),
                            },
                        },
                    ],
                    summary: None,
                },
                meta.clone(),
            )
            .expect("seed media");

        let rev_before = engine.project().revision;
        let log_len_before = engine.project().activity_log.len();
        let undo_len_before = engine.undo_stack.len();

        // Failing batch: removes m1, overwrites m2 with empty intel, then fails on missing track
        let err = engine
            .apply(
                TimelineCommand::Batch {
                    commands: vec![
                        TimelineCommand::RemoveMedia {
                            media_id: "m1".to_string(),
                        },
                        TimelineCommand::AddMedia {
                            asset: MediaAsset {
                                id: "m2".to_string(),
                                name: "two_replaced.mp4".to_string(),
                                kind: MediaKind::Video,
                                role_hint: "b_roll".to_string(),
                                path: "/tmp/two_replaced.mp4".to_string(),
                                added_at: Utc::now(),
                                intelligence: MediaIntelligenceManifest::default(),
                            },
                        },
                        TimelineCommand::PlaceClip {
                            track_id: "nonexistent_track".to_string(),
                            clip: Clip {
                                id: "bad".to_string(),
                                label: "Bad".to_string(),
                                start_sec: 0.0,
                                duration_sec: 1.0,
                                source_in_sec: 0.0,
                                transform: Transform2D::default(),
                                audio: AudioSettings::default(),
                                payload: ClipKind::Media {
                                    media_id: "m2".to_string(),
                                    ken_burns: false,
                                },
                                transition_in: None,
                                playback_rate: None,
                                speed_ramp: None,
                            },
                        },
                    ],
                    summary: None,
                },
                meta,
            )
            .expect_err("batch must fail on missing track");
        assert!(matches!(err, CoreError::TrackNotFound(_)));

        // Project must be rolled back completely, including m1 & m2 intelligence
        assert_eq!(engine.project().revision, rev_before);
        assert_eq!(engine.project().activity_log.len(), log_len_before);
        assert_eq!(engine.undo_stack.len(), undo_len_before);
        assert_eq!(engine.project().media_pool.len(), 2);
        assert_eq!(
            engine
                .project()
                .media_pool
                .iter()
                .find(|m| m.id == "m1")
                .unwrap()
                .intelligence,
            intel1
        );
        let m2 = engine
            .project()
            .media_pool
            .iter()
            .find(|m| m.id == "m2")
            .unwrap();
        assert_eq!(m2.name, "two.mp4");
        assert_eq!(m2.intelligence, intel2);
        assert!(engine.removed_media_intel.is_empty());
    }

    #[test]
    fn undo_stack_evicts_at_100_entries_with_vecdeque_and_prunes_removed_intel() {
        let mut engine = ProjectEngine::new(Project::new_default(
            "eviction_test",
            AspectPreset::Landscape16x9,
        ));
        let meta = CommandMeta::default();

        let intel = MediaIntelligenceManifest {
            analyzed: true,
            duration_sec: 4.0,
            waveform_peaks: vec![0.1; 100],
            ..Default::default()
        };
        engine
            .apply(
                TimelineCommand::AddMedia {
                    asset: MediaAsset {
                        id: "m_evict".to_string(),
                        name: "evict.mp4".to_string(),
                        kind: MediaKind::Video,
                        role_hint: "a_roll".to_string(),
                        path: "/tmp/evict.mp4".to_string(),
                        added_at: Utc::now(),
                        intelligence: intel,
                    },
                },
                meta.clone(),
            )
            .expect("add media");
        engine
            .apply(
                TimelineCommand::RemoveMedia {
                    media_id: "m_evict".to_string(),
                },
                meta.clone(),
            )
            .expect("remove media");
        assert!(engine.removed_media_intel.contains_key("m_evict"));

        // Perform 105 more undoable edits so the RemoveMedia entry is evicted past the 100-entry cap
        for i in 0..105 {
            engine
                .apply(
                    TimelineCommand::SetBrandPlaybook {
                        brand_playbook_id: format!("pb-{i}"),
                    },
                    meta.clone(),
                )
                .expect("set playbook");
        }

        assert_eq!(engine.undo_stack.len(), MAX_UNDO_ENTRIES);
        // Oldest entry in VecDeque should be pb-4 (snapshot right before pb-5 was applied)
        assert_eq!(
            engine
                .undo_stack
                .front()
                .unwrap()
                .snapshot
                .brand_playbook_id,
            "pb-4"
        );
        // Removed media intelligence must be pruned once no history snapshot references m_evict
        assert!(engine.removed_media_intel.is_empty());

        // Regression check: HistorySnapshot stores only stripped metadata (no activity_log, no intelligence)
        assert!(engine.project().activity_log.len() >= 100);
        assert_eq!(
            std::mem::size_of::<HistoryMediaAsset>(),
            std::mem::size_of::<MediaAsset>() - std::mem::size_of::<MediaIntelligenceManifest>()
        );
    }

    #[test]
    fn op_committed_delta_reproduces_server_state_across_all_command_types() {
        let mut engine = ProjectEngine::new(Project::new_default(
            "Delta Parity",
            crate::model::AspectPreset::Landscape16x9,
        ));
        let mut client_project = engine.project().clone();
        let meta = CommandMeta::default();

        let mut apply_and_verify = |cmd: TimelineCommand,
                                    assert_no_media_pool_in_json: bool|
         -> (String, usize) {
            let (_, event) = engine.apply(cmd, meta.clone()).expect("apply command");
            let json = serde_json::to_string(&event).expect("serialize event");
            match event {
                EngineEvent::OpCommitted { delta, .. } => {
                    if assert_no_media_pool_in_json {
                        assert!(
                            delta.upserted_media.is_empty(),
                            "clip/timeline command should not embed media assets"
                        );
                        assert!(
                            !json.contains("waveform_peaks") && !json.contains("transcript"),
                            "timeline OpCommitted JSON must omit media waveforms and transcripts"
                        );
                    }
                    assert!(
                        client_project.apply_delta(&delta),
                        "delta should apply cleanly on matching base_revision"
                    );
                    assert_eq!(
                        &client_project,
                        engine.project(),
                        "client project after applying ProjectDelta must match server state"
                    );
                }
                other => panic!("expected OpCommitted, got {other:?}"),
            }
            let full_len = serde_json::to_string(engine.project())
                .expect("serialize full project")
                .len();
            (json, full_len)
        };

        // 1. AddMedia
        let asset = crate::model::MediaAsset {
            id: "m1".to_string(),
            name: "interview.mp4".to_string(),
            kind: crate::model::MediaKind::Video,
            role_hint: "a_roll".to_string(),
            path: "/tmp/interview.mp4".to_string(),
            added_at: Utc::now(),
            intelligence: MediaIntelligenceManifest::default(),
        };
        apply_and_verify(TimelineCommand::AddMedia { asset }, false);

        // 2. UpdateMediaIntelligence with heavy waveform & transcript
        let mut heavy_intel = MediaIntelligenceManifest {
            analyzed: true,
            duration_sec: 12.0,
            width: Some(1920),
            height: Some(1080),
            fps: Some(30.0),
            has_audio: true,
            ..MediaIntelligenceManifest::default()
        };
        heavy_intel.waveform_peaks = vec![0.42; 2000];
        heavy_intel.transcript = (0..200)
            .map(|i| crate::model::TranscriptWord {
                word: format!("word{i}"),
                start_sec: i as f64 * 0.05,
                end_sec: (i + 1) as f64 * 0.05,
            })
            .collect();
        apply_and_verify(
            TimelineCommand::UpdateMediaIntelligence {
                media_id: "m1".to_string(),
                intelligence: heavy_intel,
            },
            false,
        );

        // 3. UpdateMediaRole
        apply_and_verify(
            TimelineCommand::UpdateMediaRole {
                media_id: "m1".to_string(),
                role_hint: "b_roll".to_string(),
            },
            false,
        );

        // 4. PlaceClip (must exclude media_pool waveforms/transcripts)
        let (clip_json, full_project_len) = apply_and_verify(
            TimelineCommand::PlaceClip {
                track_id: "v1".to_string(),
                clip: Clip {
                    id: "c1".to_string(),
                    label: "Main Shot".to_string(),
                    start_sec: 0.0,
                    duration_sec: 6.0,
                    source_in_sec: 0.0,
                    transform: Transform2D::default(),
                    audio: AudioSettings::default(),
                    payload: ClipKind::Media {
                        media_id: "m1".to_string(),
                        ken_burns: false,
                    },
                    transition_in: None,
                    playback_rate: None,
                    speed_ramp: None,
                },
            },
            true,
        );
        assert!(
            clip_json.len() * 5 < full_project_len,
            "clip delta JSON ({} bytes) should be much smaller than full project JSON ({} bytes)",
            clip_json.len(),
            full_project_len
        );

        // 5. SplitClip, TrimClip, UpdateClipTransform, SetClipTransition, SetClipSpeed
        apply_and_verify(
            TimelineCommand::SplitClip {
                track_id: "v1".to_string(),
                clip_id: "c1".to_string(),
                split_at_timeline_sec: 3.0,
                right_clip_id: "c2".to_string(),
            },
            true,
        );
        apply_and_verify(
            TimelineCommand::TrimClip {
                track_id: "v1".to_string(),
                clip_id: "c2".to_string(),
                new_start_sec: Some(3.0),
                new_duration_sec: Some(2.5),
                new_source_in_sec: None,
            },
            true,
        );
        apply_and_verify(
            TimelineCommand::UpdateClipTransform {
                track_id: "v1".to_string(),
                clip_id: "c1".to_string(),
                transform: Transform2D {
                    x: 10.0,
                    y: -5.0,
                    scale: 1.15,
                    rotation_deg: 2.0,
                    opacity: 0.95,
                    smart_reframe: None,
                },
            },
            true,
        );
        apply_and_verify(
            TimelineCommand::SetClipTransition {
                track_id: "v1".to_string(),
                clip_id: "c2".to_string(),
                transition_in: Some(TransitionSpec {
                    kind: crate::model::TransitionKind::Crossfade,
                    duration_sec: 0.5,
                }),
            },
            true,
        );
        apply_and_verify(
            TimelineCommand::SetClipSpeed {
                track_id: "v1".to_string(),
                clip_id: "c1".to_string(),
                playback_rate: Some(1.5),
                speed_ramp: Some(crate::model::SpeedRampPreset::Pulse),
            },
            true,
        );

        // 6. SetColorGrade (project-level active_grade)
        let grade = ColorGrade {
            contrast: 1.25,
            ..ColorGrade::default()
        };
        apply_and_verify(
            TimelineCommand::SetColorGrade {
                grade,
                track_id: None,
                clip_id: None,
            },
            true,
        );

        // 7. PlaceGfx & UpdateGfxProps
        apply_and_verify(
            TimelineCommand::PlaceGfx {
                track_id: "g1".to_string(),
                clip_id: "g1_clip".to_string(),
                label: "Lower Third".to_string(),
                start_sec: 0.5,
                duration_sec: 2.0,
                gfx: GfxInstance {
                    asset_id: None,
                    props: serde_json::json!({ "title": "Hello" }),
                    inline_html: None,
                    motion_assertions: Vec::new(),
                },
            },
            true,
        );
        apply_and_verify(
            TimelineCommand::UpdateGfxProps {
                track_id: "g1".to_string(),
                clip_id: "g1_clip".to_string(),
                props: serde_json::json!({ "title": "Updated" }),
            },
            true,
        );

        // 8. SetAudioSettings & SetTrackFlags
        apply_and_verify(
            TimelineCommand::SetAudioSettings {
                track_id: "v1".to_string(),
                clip_id: "c1".to_string(),
                audio: AudioSettings {
                    gain_db: -3.0,
                    ..AudioSettings::default()
                },
            },
            true,
        );
        apply_and_verify(
            TimelineCommand::SetTrackFlags {
                track_id: "a1".to_string(),
                muted: Some(true),
                solo: Some(false),
                locked: None,
            },
            true,
        );

        // 9. SetCanvas & SetBrandPlaybook
        apply_and_verify(
            TimelineCommand::SetCanvas {
                canvas: crate::model::CanvasConfig::from_preset(
                    crate::model::AspectPreset::Vertical9x16,
                ),
            },
            true,
        );
        apply_and_verify(
            TimelineCommand::SetBrandPlaybook {
                brand_playbook_id: "custom-brand".to_string(),
            },
            true,
        );

        // 10. Batch spanning multiple tracks + active grade
        let batch_grade = ColorGrade {
            saturation: 1.1,
            ..ColorGrade::default()
        };
        apply_and_verify(
            TimelineCommand::Batch {
                commands: vec![
                    TimelineCommand::SetTrackFlags {
                        track_id: "a2".to_string(),
                        muted: Some(true),
                        solo: None,
                        locked: None,
                    },
                    TimelineCommand::DeleteClip {
                        track_id: "v1".to_string(),
                        clip_id: "c2".to_string(),
                    },
                    TimelineCommand::SetColorGrade {
                        grade: batch_grade,
                        track_id: None,
                        clip_id: None,
                    },
                ],
                summary: Some("multi-op batch".to_string()),
            },
            true,
        );

        // 11. RemoveMedia (removes asset and referencing clips on v1)
        apply_and_verify(
            TimelineCommand::RemoveMedia {
                media_id: "m1".to_string(),
            },
            false,
        );
        assert!(client_project.media_pool.is_empty());
    }

    #[test]
    fn apply_delta_is_idempotent_and_detects_revision_gaps() {
        let mut engine = ProjectEngine::new(Project::new_default(
            "Delta Gap",
            crate::model::AspectPreset::Landscape16x9,
        ));
        let mut client_project = engine.project().clone();
        let meta = CommandMeta::default();

        let (_, ev1) = engine
            .apply(
                TimelineCommand::SetTrackFlags {
                    track_id: "v1".to_string(),
                    muted: Some(true),
                    solo: None,
                    locked: None,
                },
                meta.clone(),
            )
            .expect("op 1");
        let (_, ev2) = engine
            .apply(
                TimelineCommand::SetTrackFlags {
                    track_id: "v1".to_string(),
                    muted: Some(false),
                    solo: None,
                    locked: None,
                },
                meta,
            )
            .expect("op 2");

        let delta1 = match ev1 {
            EngineEvent::OpCommitted { delta, .. } => delta,
            _ => unreachable!(),
        };
        let delta2 = match ev2 {
            EngineEvent::OpCommitted { delta, .. } => delta,
            _ => unreachable!(),
        };

        // Skipping delta1 and applying delta2 directly detects revision gap
        assert!(!client_project.apply_delta(&delta2));
        assert_eq!(client_project.revision, 0);

        // Applying delta1 succeeds, and re-applying delta1 is idempotent
        assert!(client_project.apply_delta(&delta1));
        let rev1_snapshot = client_project.clone();
        assert!(client_project.apply_delta(&delta1));
        assert_eq!(client_project, rev1_snapshot);

        // Applying delta2 now succeeds and matches server
        assert!(client_project.apply_delta(&delta2));
        assert_eq!(&client_project, engine.project());
    }

    #[test]
    fn remove_media_respects_user_and_agent_track_locks() {
        let mut engine = ProjectEngine::new(Project::new_default(
            "Lock Test",
            crate::model::AspectPreset::Landscape16x9,
        ));
        let user_meta = CommandMeta {
            agent_id: "user".to_string(),
            role: AgentRole::User,
            reason: None,
        };
        let agent_a = CommandMeta {
            agent_id: "agent-a".to_string(),
            role: AgentRole::Razor,
            reason: None,
        };
        let agent_b = CommandMeta {
            agent_id: "agent-b".to_string(),
            role: AgentRole::Razor,
            reason: None,
        };

        engine
            .apply(
                TimelineCommand::AddMedia {
                    asset: MediaAsset {
                        id: "m1".to_string(),
                        name: "clip.mp4".to_string(),
                        kind: crate::model::MediaKind::Video,
                        role_hint: "a_roll".to_string(),
                        path: "/tmp/clip.mp4".to_string(),
                        added_at: Utc::now(),
                        intelligence: MediaIntelligenceManifest::default(),
                    },
                },
                user_meta.clone(),
            )
            .expect("add media");
        engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "v1".to_string(),
                    clip: Clip {
                        id: "c1".to_string(),
                        label: "Shot 1".to_string(),
                        start_sec: 0.0,
                        duration_sec: 3.0,
                        source_in_sec: 0.0,
                        transform: Transform2D::default(),
                        audio: AudioSettings::default(),
                        payload: ClipKind::Media {
                            media_id: "m1".to_string(),
                            ken_burns: false,
                        },
                        transition_in: None,
                        playback_rate: None,
                        speed_ramp: None,
                    },
                },
                user_meta.clone(),
            )
            .expect("place clip");

        // 1. User-locked track rejects RemoveMedia for both user and agents
        engine
            .apply(
                TimelineCommand::SetTrackFlags {
                    track_id: "v1".to_string(),
                    muted: None,
                    solo: None,
                    locked: Some(true),
                },
                user_meta.clone(),
            )
            .expect("lock v1");

        let user_err = engine
            .apply(
                TimelineCommand::RemoveMedia {
                    media_id: "m1".to_string(),
                },
                user_meta.clone(),
            )
            .expect_err("user should not remove media referenced on locked track");
        assert!(matches!(
            user_err,
            CoreError::TrackLocked { ref track_id, ref holder }
            if track_id == "v1" && holder == "track_locked"
        ));
        assert_eq!(engine.project().media_pool.len(), 1);
        assert_eq!(
            engine
                .project()
                .tracks
                .iter()
                .find(|t| t.id == "v1")
                .unwrap()
                .clips
                .len(),
            1
        );

        // Unlock track for user, then acquire agent-a lock
        engine
            .apply(
                TimelineCommand::SetTrackFlags {
                    track_id: "v1".to_string(),
                    muted: None,
                    solo: None,
                    locked: Some(false),
                },
                user_meta.clone(),
            )
            .expect("unlock v1");

        engine
            .acquire_track_lock("v1", "agent-a", AgentRole::Razor)
            .expect("agent-a acquires lock");

        // 2. Agent-b is rejected by agent-a's track lock
        let agent_b_err = engine
            .apply(
                TimelineCommand::RemoveMedia {
                    media_id: "m1".to_string(),
                },
                agent_b,
            )
            .expect_err("agent-b should be blocked by agent-a track lock");
        assert!(matches!(
            agent_b_err,
            CoreError::TrackLocked { ref track_id, ref holder }
            if track_id == "v1" && holder == "agent-a"
        ));
        assert_eq!(engine.project().media_pool.len(), 1);

        // 3. Lock holder (agent-a) is allowed to remove the media
        engine
            .apply(
                TimelineCommand::RemoveMedia {
                    media_id: "m1".to_string(),
                },
                agent_a,
            )
            .expect("lock holder should be allowed to remove media");
        assert!(engine.project().media_pool.is_empty());
        assert!(
            engine
                .project()
                .tracks
                .iter()
                .find(|t| t.id == "v1")
                .unwrap()
                .clips
                .is_empty()
        );
    }

    #[test]
    fn undo_and_redo_preserve_updated_metadata_name_and_prompt() {
        let mut engine = ProjectEngine::new(Project::new_default(
            "Initial Title",
            crate::model::AspectPreset::Landscape16x9,
        ));
        let meta = CommandMeta::default();

        // Perform a timeline mutation that pushes an undo snapshot
        engine
            .apply(
                TimelineCommand::SetTrackFlags {
                    track_id: "v1".to_string(),
                    muted: Some(true),
                    solo: None,
                    locked: None,
                },
                meta,
            )
            .expect("mute v1");

        // Update project metadata without pushing a timeline snapshot
        engine
            .update_metadata(
                Some("Renamed Project".to_string()),
                Some("Updated creative prompt".to_string()),
            )
            .expect("update metadata");
        assert_eq!(engine.project().name, "Renamed Project");
        assert_eq!(engine.project().prompt, "Updated creative prompt");

        // Undo must revert v1.muted while preserving the updated name and prompt
        engine.undo().expect("undo");
        assert!(
            !engine
                .project()
                .tracks
                .iter()
                .find(|t| t.id == "v1")
                .unwrap()
                .muted
        );
        assert_eq!(engine.project().name, "Renamed Project");
        assert_eq!(engine.project().prompt, "Updated creative prompt");

        // Redo must re-apply v1.muted while still preserving name and prompt
        engine.redo().expect("redo");
        assert!(
            engine
                .project()
                .tracks
                .iter()
                .find(|t| t.id == "v1")
                .unwrap()
                .muted
        );
        assert_eq!(engine.project().name, "Renamed Project");
        assert_eq!(engine.project().prompt, "Updated creative prompt");
    }

    #[test]
    fn validate_intelligence_rejects_non_finite_and_invalid_newer_float_fields() {
        use crate::model::AudioEnergySection;

        let valid = MediaIntelligenceManifest {
            bpm: Some(124.0),
            bpm_confidence: Some(0.85),
            downbeats_sec: vec![0.0, 1.935],
            energy_sections: vec![AudioEnergySection {
                start_sec: 0.0,
                end_sec: 4.0,
                energy_level: 0.6,
                label: "build".to_string(),
            }],
            sfx_peak_onset_sec: Some(0.12),
            sfx_tail_decay_sec: Some(0.85),
            ..Default::default()
        };
        assert!(validate_intelligence(&valid).is_ok());

        let cases: Vec<(&str, MediaIntelligenceManifest)> = vec![
            (
                "bpm NaN",
                MediaIntelligenceManifest {
                    bpm: Some(f64::NAN),
                    ..Default::default()
                },
            ),
            (
                "bpm <= 0",
                MediaIntelligenceManifest {
                    bpm: Some(0.0),
                    ..Default::default()
                },
            ),
            (
                "bpm_confidence Inf",
                MediaIntelligenceManifest {
                    bpm_confidence: Some(f64::INFINITY),
                    ..Default::default()
                },
            ),
            (
                "bpm_confidence > 1",
                MediaIntelligenceManifest {
                    bpm_confidence: Some(1.5),
                    ..Default::default()
                },
            ),
            (
                "downbeats_sec NaN",
                MediaIntelligenceManifest {
                    downbeats_sec: vec![0.5, f64::NAN],
                    ..Default::default()
                },
            ),
            (
                "downbeats_sec negative",
                MediaIntelligenceManifest {
                    downbeats_sec: vec![-0.1],
                    ..Default::default()
                },
            ),
            (
                "energy_sections start NaN",
                MediaIntelligenceManifest {
                    energy_sections: vec![AudioEnergySection {
                        start_sec: f64::NAN,
                        end_sec: 2.0,
                        energy_level: 0.5,
                        label: "intro".to_string(),
                    }],
                    ..Default::default()
                },
            ),
            (
                "energy_sections end < start",
                MediaIntelligenceManifest {
                    energy_sections: vec![AudioEnergySection {
                        start_sec: 3.0,
                        end_sec: 1.0,
                        energy_level: 0.5,
                        label: "bad".to_string(),
                    }],
                    ..Default::default()
                },
            ),
            (
                "energy_sections energy_level Inf",
                MediaIntelligenceManifest {
                    energy_sections: vec![AudioEnergySection {
                        start_sec: 0.0,
                        end_sec: 2.0,
                        energy_level: f64::INFINITY,
                        label: "bad".to_string(),
                    }],
                    ..Default::default()
                },
            ),
            (
                "energy_sections energy_level negative",
                MediaIntelligenceManifest {
                    energy_sections: vec![AudioEnergySection {
                        start_sec: 0.0,
                        end_sec: 2.0,
                        energy_level: -0.2,
                        label: "bad".to_string(),
                    }],
                    ..Default::default()
                },
            ),
            (
                "sfx_peak_onset_sec NaN",
                MediaIntelligenceManifest {
                    sfx_peak_onset_sec: Some(f64::NAN),
                    ..Default::default()
                },
            ),
            (
                "sfx_peak_onset_sec negative",
                MediaIntelligenceManifest {
                    sfx_peak_onset_sec: Some(-0.5),
                    ..Default::default()
                },
            ),
            (
                "sfx_tail_decay_sec Inf",
                MediaIntelligenceManifest {
                    sfx_tail_decay_sec: Some(f64::INFINITY),
                    ..Default::default()
                },
            ),
            (
                "sfx_tail_decay_sec negative",
                MediaIntelligenceManifest {
                    sfx_tail_decay_sec: Some(-1.0),
                    ..Default::default()
                },
            ),
        ];

        for (label, manifest) in cases {
            assert!(
                validate_intelligence(&manifest).is_err(),
                "expected validate_intelligence to reject case: {label}"
            );
        }
    }
}
