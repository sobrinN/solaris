use std::ops::Deref;
use std::path::PathBuf;

use solaris_core_ir::{
    AgentRole, AspectPreset, BrandPlaybook, Clip, CommandMeta, ExportJobStatus, ExportRequest,
    LogEntry, MediaAsset, OpResult, Project, SavedCodeAsset, TimelineCommand, TranscriptWord,
};
use solaris_media_engine::{BrandFontData, ClipGfxDomAudit};

use crate::backend::{BoxFuture, CapturedFrame, KeyframeResult, SolarisBackend};
use crate::error::AgentError;

/// Zero-field `SolarisBackend` test double with standard unused-stub defaults.
#[derive(Debug, Default, Clone, Copy)]
pub struct StubBackend;

static STUB_BACKEND: StubBackend = StubBackend;

impl SolarisBackend for StubBackend {
    fn list_projects(&self) -> BoxFuture<'_, Result<Vec<serde_json::Value>, AgentError>> {
        Box::pin(async { Ok(vec![]) })
    }

    fn create_project(
        &self,
        _name: String,
        _aspect_preset: Option<AspectPreset>,
        _brand_playbook_id: Option<String>,
        _prompt: Option<String>,
        _template_id: Option<String>,
    ) -> BoxFuture<'_, Result<Project, AgentError>> {
        Box::pin(async { Err(AgentError::Backend("unused".into())) })
    }

    fn get_project(&self, _project_id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
        Box::pin(async { Err(AgentError::Backend("unused".into())) })
    }

    fn apply_op(
        &self,
        _project_id: &str,
        _command: TimelineCommand,
        _meta: CommandMeta,
    ) -> BoxFuture<'_, Result<(OpResult, Project), AgentError>> {
        Box::pin(async { Err(AgentError::Backend("unused".into())) })
    }

    fn undo(&self, _project_id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
        Box::pin(async { Err(AgentError::Backend("unused".into())) })
    }

    fn redo(&self, _project_id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
        Box::pin(async { Err(AgentError::Backend("unused".into())) })
    }

    fn acquire_track_lock(
        &self,
        _project_id: &str,
        _track_id: &str,
        _agent_id: &str,
        _role: AgentRole,
    ) -> BoxFuture<'_, Result<(), AgentError>> {
        Box::pin(async { Ok(()) })
    }

    fn release_track_lock(
        &self,
        _project_id: &str,
        _track_id: &str,
        _agent_id: &str,
    ) -> BoxFuture<'_, Result<(), AgentError>> {
        Box::pin(async { Ok(()) })
    }

    fn import_media_paths(
        &self,
        _project_id: &str,
        _paths: Vec<(String, Option<String>)>,
    ) -> BoxFuture<'_, Result<Vec<MediaAsset>, AgentError>> {
        Box::pin(async { Ok(vec![]) })
    }

    fn transcribe_media(
        &self,
        _project_id: &str,
        _media_id: &str,
        _language: Option<String>,
    ) -> BoxFuture<'_, Result<Vec<TranscriptWord>, AgentError>> {
        Box::pin(async { Ok(vec![]) })
    }

    fn extract_keyframes(
        &self,
        _project_id: &str,
        _media_id: &str,
        _timestamps_sec: Vec<f64>,
    ) -> BoxFuture<'_, Result<Vec<KeyframeResult>, AgentError>> {
        Box::pin(async { Ok(vec![]) })
    }

    fn capture_preview_frame(
        &self,
        _project_id: &str,
        _time_sec: f64,
    ) -> BoxFuture<'_, Result<CapturedFrame, AgentError>> {
        Box::pin(async { Err(AgentError::Backend("unused".into())) })
    }

    fn list_brands(&self) -> BoxFuture<'_, Result<Vec<BrandPlaybook>, AgentError>> {
        Box::pin(async { Ok(vec![]) })
    }

    fn get_brand(&self, _brand_id: &str) -> BoxFuture<'_, Result<BrandPlaybook, AgentError>> {
        Box::pin(async { Err(AgentError::Backend("unused".into())) })
    }

    fn list_assets(&self) -> BoxFuture<'_, Result<Vec<SavedCodeAsset>, AgentError>> {
        Box::pin(async { Ok(vec![]) })
    }

    fn save_asset(
        &self,
        asset: SavedCodeAsset,
    ) -> BoxFuture<'_, Result<SavedCodeAsset, AgentError>> {
        Box::pin(async { Ok(asset) })
    }

    fn start_export(
        &self,
        _project_id: &str,
        _req: ExportRequest,
    ) -> BoxFuture<'_, Result<ExportJobStatus, AgentError>> {
        Box::pin(async { Err(AgentError::Backend("unused".into())) })
    }

    fn emit_cursor_pulse(
        &self,
        _project_id: &str,
        _agent_id: &str,
        _role: AgentRole,
        _ui_anchor: &str,
        _label: &str,
    ) -> BoxFuture<'_, Result<(), AgentError>> {
        Box::pin(async { Ok(()) })
    }

    fn emit_playhead_seek(
        &self,
        _project_id: &str,
        _time_sec: f64,
        _agent_id: &str,
        _role: AgentRole,
    ) -> BoxFuture<'_, Result<(), AgentError>> {
        Box::pin(async { Ok(()) })
    }
}

/// Test-only delegation trait mirroring all 30 methods on [`SolarisBackend`].
///
/// Implementors override only the methods relevant to a test (and optionally [`inner`](Self::inner)
/// when wrapping another backend) and wrap themselves in [`TestBackendAdapter`].
pub trait TestBackendDelegate: Send + Sync {
    fn inner(&self) -> &dyn SolarisBackend {
        &STUB_BACKEND
    }

    fn list_projects(&self) -> BoxFuture<'_, Result<Vec<serde_json::Value>, AgentError>> {
        self.inner().list_projects()
    }

    fn create_project(
        &self,
        name: String,
        aspect_preset: Option<AspectPreset>,
        brand_playbook_id: Option<String>,
        prompt: Option<String>,
        template_id: Option<String>,
    ) -> BoxFuture<'_, Result<Project, AgentError>> {
        self.inner()
            .create_project(name, aspect_preset, brand_playbook_id, prompt, template_id)
    }

    fn get_project(&self, project_id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
        self.inner().get_project(project_id)
    }

    fn apply_op(
        &self,
        project_id: &str,
        command: TimelineCommand,
        meta: CommandMeta,
    ) -> BoxFuture<'_, Result<(OpResult, Project), AgentError>> {
        self.inner().apply_op(project_id, command, meta)
    }

    fn undo(&self, project_id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
        self.inner().undo(project_id)
    }

    fn redo(&self, project_id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
        self.inner().redo(project_id)
    }

    fn acquire_track_lock(
        &self,
        project_id: &str,
        track_id: &str,
        agent_id: &str,
        role: AgentRole,
    ) -> BoxFuture<'_, Result<(), AgentError>> {
        self.inner()
            .acquire_track_lock(project_id, track_id, agent_id, role)
    }

    fn release_track_lock(
        &self,
        project_id: &str,
        track_id: &str,
        agent_id: &str,
    ) -> BoxFuture<'_, Result<(), AgentError>> {
        self.inner()
            .release_track_lock(project_id, track_id, agent_id)
    }

    fn import_media_paths(
        &self,
        project_id: &str,
        paths: Vec<(String, Option<String>)>,
    ) -> BoxFuture<'_, Result<Vec<MediaAsset>, AgentError>> {
        self.inner().import_media_paths(project_id, paths)
    }

    fn transcribe_media(
        &self,
        project_id: &str,
        media_id: &str,
        language: Option<String>,
    ) -> BoxFuture<'_, Result<Vec<TranscriptWord>, AgentError>> {
        self.inner()
            .transcribe_media(project_id, media_id, language)
    }

    fn extract_keyframes(
        &self,
        project_id: &str,
        media_id: &str,
        timestamps_sec: Vec<f64>,
    ) -> BoxFuture<'_, Result<Vec<KeyframeResult>, AgentError>> {
        self.inner()
            .extract_keyframes(project_id, media_id, timestamps_sec)
    }

    fn capture_preview_frame(
        &self,
        project_id: &str,
        time_sec: f64,
    ) -> BoxFuture<'_, Result<CapturedFrame, AgentError>> {
        self.inner().capture_preview_frame(project_id, time_sec)
    }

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

    fn list_brands(&self) -> BoxFuture<'_, Result<Vec<BrandPlaybook>, AgentError>> {
        self.inner().list_brands()
    }

    fn get_brand(&self, brand_id: &str) -> BoxFuture<'_, Result<BrandPlaybook, AgentError>> {
        self.inner().get_brand(brand_id)
    }

    fn list_assets(&self) -> BoxFuture<'_, Result<Vec<SavedCodeAsset>, AgentError>> {
        self.inner().list_assets()
    }

    fn save_asset(
        &self,
        asset: SavedCodeAsset,
    ) -> BoxFuture<'_, Result<SavedCodeAsset, AgentError>> {
        self.inner().save_asset(asset)
    }

    fn start_export(
        &self,
        project_id: &str,
        req: ExportRequest,
    ) -> BoxFuture<'_, Result<ExportJobStatus, AgentError>> {
        self.inner().start_export(project_id, req)
    }

    fn emit_cursor_pulse(
        &self,
        project_id: &str,
        agent_id: &str,
        role: AgentRole,
        ui_anchor: &str,
        label: &str,
    ) -> BoxFuture<'_, Result<(), AgentError>> {
        self.inner()
            .emit_cursor_pulse(project_id, agent_id, role, ui_anchor, label)
    }

    fn emit_playhead_seek(
        &self,
        project_id: &str,
        time_sec: f64,
        agent_id: &str,
        role: AgentRole,
    ) -> BoxFuture<'_, Result<(), AgentError>> {
        self.inner()
            .emit_playhead_seek(project_id, time_sec, agent_id, role)
    }

    fn read_document_excerpt(
        &self,
        project_id: &str,
        media_id: &str,
        max_chars: usize,
    ) -> BoxFuture<'_, Result<Option<String>, AgentError>> {
        self.inner()
            .read_document_excerpt(project_id, media_id, max_chars)
    }

    fn prepare_llm_video_proxy(
        &self,
        project_id: &str,
        media_id: &str,
        max_bytes: usize,
    ) -> BoxFuture<'_, Result<Option<String>, AgentError>> {
        self.inner()
            .prepare_llm_video_proxy(project_id, media_id, max_bytes)
    }

    fn read_media_image_base64(
        &self,
        project_id: &str,
        media_id: &str,
    ) -> BoxFuture<'_, Result<Option<(String, String)>, AgentError>> {
        self.inner().read_media_image_base64(project_id, media_id)
    }

    fn read_media_audio_base64(
        &self,
        project_id: &str,
        media_id: &str,
        max_sec: f64,
    ) -> BoxFuture<'_, Result<Option<(String, String)>, AgentError>> {
        self.inner()
            .read_media_audio_base64(project_id, media_id, max_sec)
    }

    fn spawn_release_track_lock(&self, project_id: &str, track_id: &str, agent_id: &str) {
        self.inner()
            .spawn_release_track_lock(project_id, track_id, agent_id)
    }

    fn emit_log(&self, entry: LogEntry) {
        self.inner().emit_log(entry)
    }

    fn allowed_reference_dirs(&self) -> Vec<PathBuf> {
        self.inner().allowed_reference_dirs()
    }

    fn load_brand_fonts(
        &self,
        brand_id: &str,
    ) -> BoxFuture<'_, Result<Vec<BrandFontData>, AgentError>> {
        self.inner().load_brand_fonts(brand_id)
    }

    fn resolve_readable_path(&self, raw_path: &str) -> BoxFuture<'_, Result<PathBuf, AgentError>> {
        self.inner().resolve_readable_path(raw_path)
    }

    fn audit_gfx_clip_via_chromium(
        &self,
        project_id: &str,
        clip: &Clip,
    ) -> BoxFuture<'_, Result<Option<ClipGfxDomAudit>, AgentError>> {
        self.inner().audit_gfx_clip_via_chromium(project_id, clip)
    }
}

/// Newtype adapter implementing [`SolarisBackend`] for any [`TestBackendDelegate`],
/// avoiding coherence conflicts with downstream implementations such as `AppState`.
#[derive(Debug, Default, Clone)]
pub struct TestBackendAdapter<T>(pub T);

impl<T> TestBackendAdapter<T> {
    pub fn new(inner: T) -> Self {
        Self(inner)
    }
}

impl<T> Deref for TestBackendAdapter<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T: TestBackendDelegate> SolarisBackend for TestBackendAdapter<T> {
    fn list_projects(&self) -> BoxFuture<'_, Result<Vec<serde_json::Value>, AgentError>> {
        self.0.list_projects()
    }

    fn create_project(
        &self,
        name: String,
        aspect_preset: Option<AspectPreset>,
        brand_playbook_id: Option<String>,
        prompt: Option<String>,
        template_id: Option<String>,
    ) -> BoxFuture<'_, Result<Project, AgentError>> {
        self.0
            .create_project(name, aspect_preset, brand_playbook_id, prompt, template_id)
    }

    fn get_project(&self, project_id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
        self.0.get_project(project_id)
    }

    fn apply_op(
        &self,
        project_id: &str,
        command: TimelineCommand,
        meta: CommandMeta,
    ) -> BoxFuture<'_, Result<(OpResult, Project), AgentError>> {
        self.0.apply_op(project_id, command, meta)
    }

    fn undo(&self, project_id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
        self.0.undo(project_id)
    }

    fn redo(&self, project_id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
        self.0.redo(project_id)
    }

    fn acquire_track_lock(
        &self,
        project_id: &str,
        track_id: &str,
        agent_id: &str,
        role: AgentRole,
    ) -> BoxFuture<'_, Result<(), AgentError>> {
        self.0
            .acquire_track_lock(project_id, track_id, agent_id, role)
    }

    fn release_track_lock(
        &self,
        project_id: &str,
        track_id: &str,
        agent_id: &str,
    ) -> BoxFuture<'_, Result<(), AgentError>> {
        self.0.release_track_lock(project_id, track_id, agent_id)
    }

    fn import_media_paths(
        &self,
        project_id: &str,
        paths: Vec<(String, Option<String>)>,
    ) -> BoxFuture<'_, Result<Vec<MediaAsset>, AgentError>> {
        self.0.import_media_paths(project_id, paths)
    }

    fn transcribe_media(
        &self,
        project_id: &str,
        media_id: &str,
        language: Option<String>,
    ) -> BoxFuture<'_, Result<Vec<TranscriptWord>, AgentError>> {
        self.0.transcribe_media(project_id, media_id, language)
    }

    fn extract_keyframes(
        &self,
        project_id: &str,
        media_id: &str,
        timestamps_sec: Vec<f64>,
    ) -> BoxFuture<'_, Result<Vec<KeyframeResult>, AgentError>> {
        self.0
            .extract_keyframes(project_id, media_id, timestamps_sec)
    }

    fn capture_preview_frame(
        &self,
        project_id: &str,
        time_sec: f64,
    ) -> BoxFuture<'_, Result<CapturedFrame, AgentError>> {
        self.0.capture_preview_frame(project_id, time_sec)
    }

    fn capture_preview_frames(
        &self,
        project_id: &str,
        timestamps_sec: Vec<f64>,
    ) -> BoxFuture<'_, Result<Vec<Result<CapturedFrame, AgentError>>, AgentError>> {
        self.0.capture_preview_frames(project_id, timestamps_sec)
    }

    fn list_brands(&self) -> BoxFuture<'_, Result<Vec<BrandPlaybook>, AgentError>> {
        self.0.list_brands()
    }

    fn get_brand(&self, brand_id: &str) -> BoxFuture<'_, Result<BrandPlaybook, AgentError>> {
        self.0.get_brand(brand_id)
    }

    fn list_assets(&self) -> BoxFuture<'_, Result<Vec<SavedCodeAsset>, AgentError>> {
        self.0.list_assets()
    }

    fn save_asset(
        &self,
        asset: SavedCodeAsset,
    ) -> BoxFuture<'_, Result<SavedCodeAsset, AgentError>> {
        self.0.save_asset(asset)
    }

    fn start_export(
        &self,
        project_id: &str,
        req: ExportRequest,
    ) -> BoxFuture<'_, Result<ExportJobStatus, AgentError>> {
        self.0.start_export(project_id, req)
    }

    fn emit_cursor_pulse(
        &self,
        project_id: &str,
        agent_id: &str,
        role: AgentRole,
        ui_anchor: &str,
        label: &str,
    ) -> BoxFuture<'_, Result<(), AgentError>> {
        self.0
            .emit_cursor_pulse(project_id, agent_id, role, ui_anchor, label)
    }

    fn emit_playhead_seek(
        &self,
        project_id: &str,
        time_sec: f64,
        agent_id: &str,
        role: AgentRole,
    ) -> BoxFuture<'_, Result<(), AgentError>> {
        self.0
            .emit_playhead_seek(project_id, time_sec, agent_id, role)
    }

    fn read_document_excerpt(
        &self,
        project_id: &str,
        media_id: &str,
        max_chars: usize,
    ) -> BoxFuture<'_, Result<Option<String>, AgentError>> {
        self.0
            .read_document_excerpt(project_id, media_id, max_chars)
    }

    fn prepare_llm_video_proxy(
        &self,
        project_id: &str,
        media_id: &str,
        max_bytes: usize,
    ) -> BoxFuture<'_, Result<Option<String>, AgentError>> {
        self.0
            .prepare_llm_video_proxy(project_id, media_id, max_bytes)
    }

    fn read_media_image_base64(
        &self,
        project_id: &str,
        media_id: &str,
    ) -> BoxFuture<'_, Result<Option<(String, String)>, AgentError>> {
        self.0.read_media_image_base64(project_id, media_id)
    }

    fn read_media_audio_base64(
        &self,
        project_id: &str,
        media_id: &str,
        max_sec: f64,
    ) -> BoxFuture<'_, Result<Option<(String, String)>, AgentError>> {
        self.0
            .read_media_audio_base64(project_id, media_id, max_sec)
    }

    fn spawn_release_track_lock(&self, project_id: &str, track_id: &str, agent_id: &str) {
        self.0
            .spawn_release_track_lock(project_id, track_id, agent_id)
    }

    fn emit_log(&self, entry: LogEntry) {
        self.0.emit_log(entry)
    }

    fn allowed_reference_dirs(&self) -> Vec<PathBuf> {
        self.0.allowed_reference_dirs()
    }

    fn load_brand_fonts(
        &self,
        brand_id: &str,
    ) -> BoxFuture<'_, Result<Vec<BrandFontData>, AgentError>> {
        self.0.load_brand_fonts(brand_id)
    }

    fn resolve_readable_path(&self, raw_path: &str) -> BoxFuture<'_, Result<PathBuf, AgentError>> {
        self.0.resolve_readable_path(raw_path)
    }

    fn audit_gfx_clip_via_chromium(
        &self,
        project_id: &str,
        clip: &Clip,
    ) -> BoxFuture<'_, Result<Option<ClipGfxDomAudit>, AgentError>> {
        self.0.audit_gfx_clip_via_chromium(project_id, clip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stub_backend_returns_standard_defaults() {
        let stub = StubBackend;
        assert!(stub.list_projects().await.unwrap().is_empty());
        assert!(stub.get_project("p1").await.is_err());
        assert!(stub.list_brands().await.unwrap().is_empty());
        assert!(stub.get_brand("b1").await.is_err());
        assert!(stub.resolve_readable_path("/tmp/nope").await.is_err());
    }

    #[tokio::test]
    async fn delegate_adapter_inherits_defaults_and_forwards_wrapper_inner() {
        struct CustomInner;

        impl TestBackendDelegate for CustomInner {
            fn capture_preview_frame(
                &self,
                _project_id: &str,
                time_sec: f64,
            ) -> BoxFuture<'_, Result<CapturedFrame, AgentError>> {
                Box::pin(async move {
                    Ok(CapturedFrame {
                        time_sec,
                        width: 10,
                        height: 20,
                        png_base64: "ok".to_string(),
                        note: "inner".to_string(),
                    })
                })
            }

            fn resolve_readable_path(
                &self,
                raw_path: &str,
            ) -> BoxFuture<'_, Result<PathBuf, AgentError>> {
                let p = PathBuf::from(raw_path);
                Box::pin(async move { Ok(p) })
            }
        }

        struct Wrapper {
            inner: TestBackendAdapter<CustomInner>,
        }

        impl TestBackendDelegate for Wrapper {
            fn inner(&self) -> &dyn SolarisBackend {
                &self.inner
            }
        }

        let wrapped = TestBackendAdapter(Wrapper {
            inner: TestBackendAdapter(CustomInner),
        });

        let frames = wrapped
            .capture_preview_frames("p1", vec![1.0, 2.0])
            .await
            .unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].as_ref().unwrap().time_sec, 1.0);
        assert_eq!(frames[1].as_ref().unwrap().time_sec, 2.0);
        assert_eq!(
            wrapped.resolve_readable_path("/tmp/foo").await.unwrap(),
            PathBuf::from("/tmp/foo")
        );
        assert!(wrapped.list_projects().await.unwrap().is_empty());
    }
}
