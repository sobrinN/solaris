use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use solaris_core_ir::{
    AgentRole, AspectPreset, BrandPlaybook, CommandMeta, ExportJobStatus, ExportRequest, LogEntry,
    MediaAsset, OpResult, Project, SavedCodeAsset, TimelineCommand, TranscriptWord,
};

use crate::error::AgentError;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyframeResult {
    pub time_sec: f64,
    pub png_base64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapturedFrame {
    pub time_sec: f64,
    pub width: u32,
    pub height: u32,
    pub png_base64: String,
    pub note: String,
}

pub trait SolarisBackend: Send + Sync {
    fn list_projects(&self) -> BoxFuture<'_, Result<Vec<serde_json::Value>, AgentError>>;

    fn create_project(
        &self,
        name: String,
        aspect_preset: Option<AspectPreset>,
        brand_playbook_id: Option<String>,
        prompt: Option<String>,
        template_id: Option<String>,
    ) -> BoxFuture<'_, Result<Project, AgentError>>;

    fn get_project(&self, project_id: &str) -> BoxFuture<'_, Result<Project, AgentError>>;

    fn apply_op(
        &self,
        project_id: &str,
        command: TimelineCommand,
        meta: CommandMeta,
    ) -> BoxFuture<'_, Result<(OpResult, Project), AgentError>>;

    fn undo(&self, project_id: &str) -> BoxFuture<'_, Result<Project, AgentError>>;

    fn redo(&self, project_id: &str) -> BoxFuture<'_, Result<Project, AgentError>>;

    fn acquire_track_lock(
        &self,
        project_id: &str,
        track_id: &str,
        agent_id: &str,
        role: AgentRole,
    ) -> BoxFuture<'_, Result<(), AgentError>>;

    fn release_track_lock(
        &self,
        project_id: &str,
        track_id: &str,
        agent_id: &str,
    ) -> BoxFuture<'_, Result<(), AgentError>>;

    fn import_media_paths(
        &self,
        project_id: &str,
        paths: Vec<(String, Option<String>)>,
    ) -> BoxFuture<'_, Result<Vec<MediaAsset>, AgentError>>;

    fn transcribe_media(
        &self,
        project_id: &str,
        media_id: &str,
        language: Option<String>,
    ) -> BoxFuture<'_, Result<Vec<TranscriptWord>, AgentError>>;

    fn extract_keyframes(
        &self,
        project_id: &str,
        media_id: &str,
        timestamps_sec: Vec<f64>,
    ) -> BoxFuture<'_, Result<Vec<KeyframeResult>, AgentError>>;

    fn capture_preview_frame(
        &self,
        project_id: &str,
        time_sec: f64,
    ) -> BoxFuture<'_, Result<CapturedFrame, AgentError>>;

    fn capture_preview_frames(
        &self,
        project_id: &str,
        timestamps_sec: Vec<f64>,
    ) -> BoxFuture<'_, Result<Vec<Result<CapturedFrame, AgentError>>, AgentError>> {
        let pid = project_id.to_string();
        Box::pin(async move {
            let mut results = Vec::with_capacity(timestamps_sec.len());
            for ts in timestamps_sec {
                results.push(self.capture_preview_frame(&pid, ts).await);
            }
            Ok(results)
        })
    }

    fn list_brands(&self) -> BoxFuture<'_, Result<Vec<BrandPlaybook>, AgentError>>;

    fn get_brand(&self, brand_id: &str) -> BoxFuture<'_, Result<BrandPlaybook, AgentError>>;

    fn list_assets(&self) -> BoxFuture<'_, Result<Vec<SavedCodeAsset>, AgentError>>;

    fn save_asset(
        &self,
        asset: SavedCodeAsset,
    ) -> BoxFuture<'_, Result<SavedCodeAsset, AgentError>>;

    fn start_export(
        &self,
        project_id: &str,
        req: ExportRequest,
    ) -> BoxFuture<'_, Result<ExportJobStatus, AgentError>>;

    fn emit_cursor_pulse(
        &self,
        project_id: &str,
        agent_id: &str,
        role: AgentRole,
        ui_anchor: &str,
        label: &str,
    ) -> BoxFuture<'_, Result<(), AgentError>>;

    fn emit_playhead_seek(
        &self,
        project_id: &str,
        time_sec: f64,
        agent_id: &str,
        role: AgentRole,
    ) -> BoxFuture<'_, Result<(), AgentError>>;

    /// Read a bounded text excerpt from a `MediaKind::Document` file (e.g. `.md`, `.txt`, `.pdf`).
    fn read_document_excerpt(
        &self,
        _project_id: &str,
        _media_id: &str,
        _max_chars: usize,
    ) -> BoxFuture<'_, Result<Option<String>, AgentError>> {
        Box::pin(async { Ok(None) })
    }

    /// Generate a compact 480p low-FPS base64 MP4 video proxy within `max_bytes` for native omni-modal LLMs.
    fn prepare_llm_video_proxy(
        &self,
        _project_id: &str,
        _media_id: &str,
        _max_bytes: usize,
    ) -> BoxFuture<'_, Result<Option<String>, AgentError>> {
        Box::pin(async { Ok(None) })
    }

    /// Read a compact resized base64 image `(mime_type, base64_data)` for a `MediaKind::Image` asset.
    fn read_media_image_base64(
        &self,
        _project_id: &str,
        _media_id: &str,
    ) -> BoxFuture<'_, Result<Option<(String, String)>, AgentError>> {
        Box::pin(async { Ok(None) })
    }

    /// Read a compact base64 audio clip `(format, base64_data)` up to `max_sec` for a voice/audio asset.
    fn read_media_audio_base64(
        &self,
        _project_id: &str,
        _media_id: &str,
        _max_sec: f64,
    ) -> BoxFuture<'_, Result<Option<(String, String)>, AgentError>> {
        Box::pin(async { Ok(None) })
    }

    /// Best-effort non-blocking track lock release used by RAII drop guards holding `&dyn SolarisBackend`.
    fn spawn_release_track_lock(&self, _project_id: &str, _track_id: &str, _agent_id: &str) {}

    /// Emit a structured diagnostic log entry to the workspace log bus / UI Logs panel.
    fn emit_log(&self, _entry: LogEntry) {}

    /// Directories (e.g., workspace `uploads/`, `brands_media/`, `exports/`) that
    /// `preview.compare_reference` is permitted to read reference frames from.
    fn allowed_reference_dirs(&self) -> Vec<std::path::PathBuf> {
        Vec::new()
    }

    /// Load confined, base64-encoded brand font files for a brand playbook.
    fn load_brand_fonts(
        &self,
        _brand_id: &str,
    ) -> BoxFuture<'_, Result<Vec<solaris_media_engine::BrandFontData>, AgentError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    /// Resolve a readable path through the backend's confined `AssetStorage` boundary.
    fn resolve_readable_path(
        &self,
        _raw_path: &str,
    ) -> BoxFuture<'_, Result<std::path::PathBuf, AgentError>> {
        Box::pin(async {
            Err(AgentError::ToolError(
                "path resolution is not permitted".to_string(),
            ))
        })
    }

    /// Resolve an already-materialized local or cached readable path through the
    /// backend's confined `AssetStorage` boundary without triggering remote downloads.
    fn resolve_existing_readable_path(
        &self,
        raw_path: &str,
    ) -> BoxFuture<'_, Result<std::path::PathBuf, AgentError>> {
        self.resolve_readable_path(raw_path)
    }

    /// Fast single-clip Chromium CDP preflight audit used for live inspection while Gfx agents build.
    fn audit_gfx_clip_via_chromium(
        &self,
        _project_id: &str,
        _clip: &solaris_core_ir::Clip,
    ) -> BoxFuture<'_, Result<Option<solaris_media_engine::ClipGfxDomAudit>, AgentError>> {
        Box::pin(async { Ok(None) })
    }

    /// Project-level deterministic Chromium CDP DOM, Safe-Zone, Craft, Motion & WCAG AA contrast
    /// audit across active GFX clips. Returns `Ok(None)` when headless Chromium is unavailable.
    ///
    /// Server backends override this to reuse their shared `CdpAuditSessionPool` and pre-probed
    /// `MediaToolchain`. The default implementation falls back to the standalone
    /// `audit_project_gfx_via_chromium` function for in-memory/test backends.
    fn audit_project_gfx_via_chromium(
        &self,
        project: &solaris_core_ir::Project,
        brand_tokens: &solaris_core_ir::BrandTokens,
        saved_assets: &[solaris_core_ir::SavedCodeAsset],
        brand_fonts: &[solaris_media_engine::BrandFontData],
        only_clip_ids: Option<&std::collections::HashSet<String>>,
    ) -> BoxFuture<'_, Result<Option<Vec<solaris_media_engine::ClipGfxDomAudit>>, AgentError>> {
        let proj_clone = project.clone();
        let tokens_clone = brand_tokens.clone();
        let assets_clone = saved_assets.to_vec();
        let fonts_clone = brand_fonts.to_vec();
        let only_ids_clone = only_clip_ids.cloned();
        Box::pin(async move {
            let res = tokio::task::spawn_blocking(move || {
                let toolchain = solaris_media_engine::MediaToolchain::from_env();
                solaris_media_engine::audit_project_gfx_via_chromium(
                    &toolchain,
                    &proj_clone,
                    &tokens_clone,
                    &assets_clone,
                    &fonts_clone,
                    only_ids_clone.as_ref(),
                )
            })
            .await
            .map_err(|e| AgentError::Backend(format!("CDP audit task panicked: {e}")))?;

            match res {
                Ok(audits) => Ok(Some(audits)),
                Err(solaris_media_engine::MediaError::ToolchainUnavailable(_)) => Ok(None),
                Err(err) => Err(AgentError::Backend(err.to_string())),
            }
        })
    }
}
