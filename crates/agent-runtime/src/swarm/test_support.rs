use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::json;
use solaris_core_ir::{
    AgentRole, AspectPreset, BrandPlaybook, CommandMeta, ExportJobStatus, ExportRequest, LogEntry,
    MediaAsset, OpResult, Project, ProjectEngine, SavedCodeAsset, TimelineCommand, TranscriptWord,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::RwLock;

use super::SwarmRunRequest;
use super::request::SwarmRunMode;
use crate::backend::{BoxFuture, CapturedFrame, KeyframeResult, SolarisBackend};
use crate::error::AgentError;
use crate::openrouter::{OpenRouterClient, OpenRouterConfig};

pub(crate) struct InMemBackend {
    pub(crate) engine: RwLock<ProjectEngine>,
    pub(crate) assets: Vec<SavedCodeAsset>,
    pub(crate) brand: BrandPlaybook,
    pub(crate) transcribed: Mutex<Vec<String>>,
    pub(crate) logs: Mutex<Vec<LogEntry>>,
    pub(crate) transcribe_delay: Duration,
    pub(crate) transcribe_delays_by_id: Mutex<HashMap<String, Duration>>,
    pub(crate) transcribe_failures: Mutex<HashSet<String>>,
    pub(crate) transcribe_words: Mutex<HashMap<String, Vec<TranscriptWord>>>,
    pub(crate) transcribe_in_flight: AtomicUsize,
    pub(crate) transcribe_max_in_flight: AtomicUsize,
    pub(crate) media_prep_delay: Duration,
    pub(crate) media_prep_in_flight: AtomicUsize,
    pub(crate) media_prep_max_in_flight: AtomicUsize,
    pub(crate) doc_read_counts: Mutex<HashMap<String, usize>>,
    pub(crate) doc_excerpts: Mutex<HashMap<String, String>>,
    pub(crate) video_proxies: Mutex<HashMap<String, Option<String>>>,
    pub(crate) video_proxy_failures: Mutex<HashSet<String>>,
    pub(crate) keyframes_by_id: Mutex<HashMap<String, Vec<KeyframeResult>>>,
    pub(crate) images_by_id: Mutex<HashMap<String, (String, String)>>,
    pub(crate) audio_by_id: Mutex<HashMap<String, (String, String)>>,
}

struct InFlightGuard<'a> {
    counter: &'a AtomicUsize,
}

impl<'a> InFlightGuard<'a> {
    fn enter(counter: &'a AtomicUsize, max_counter: &AtomicUsize) -> Self {
        let now = counter.fetch_add(1, Ordering::SeqCst) + 1;
        max_counter.fetch_max(now, Ordering::SeqCst);
        Self { counter }
    }
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::SeqCst);
    }
}

impl InMemBackend {
    pub(crate) fn new(project: Project, assets: Vec<SavedCodeAsset>) -> Arc<Self> {
        Arc::new(Self {
            engine: RwLock::new(ProjectEngine::new(project)),
            assets,
            brand: BrandPlaybook::solaris_default(),
            transcribed: Mutex::new(Vec::new()),
            logs: Mutex::new(Vec::new()),
            transcribe_delay: Duration::ZERO,
            transcribe_delays_by_id: Mutex::new(HashMap::new()),
            transcribe_failures: Mutex::new(HashSet::new()),
            transcribe_words: Mutex::new(HashMap::new()),
            transcribe_in_flight: AtomicUsize::new(0),
            transcribe_max_in_flight: AtomicUsize::new(0),
            media_prep_delay: Duration::ZERO,
            media_prep_in_flight: AtomicUsize::new(0),
            media_prep_max_in_flight: AtomicUsize::new(0),
            doc_read_counts: Mutex::new(HashMap::new()),
            doc_excerpts: Mutex::new(HashMap::new()),
            video_proxies: Mutex::new(HashMap::new()),
            video_proxy_failures: Mutex::new(HashSet::new()),
            keyframes_by_id: Mutex::new(HashMap::new()),
            images_by_id: Mutex::new(HashMap::new()),
            audio_by_id: Mutex::new(HashMap::new()),
        })
    }

    pub(crate) fn with_delays(
        project: Project,
        assets: Vec<SavedCodeAsset>,
        transcribe_delay: Duration,
        media_prep_delay: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            engine: RwLock::new(ProjectEngine::new(project)),
            assets,
            brand: BrandPlaybook::solaris_default(),
            transcribed: Mutex::new(Vec::new()),
            logs: Mutex::new(Vec::new()),
            transcribe_delay,
            transcribe_delays_by_id: Mutex::new(HashMap::new()),
            transcribe_failures: Mutex::new(HashSet::new()),
            transcribe_words: Mutex::new(HashMap::new()),
            transcribe_in_flight: AtomicUsize::new(0),
            transcribe_max_in_flight: AtomicUsize::new(0),
            media_prep_delay,
            media_prep_in_flight: AtomicUsize::new(0),
            media_prep_max_in_flight: AtomicUsize::new(0),
            doc_read_counts: Mutex::new(HashMap::new()),
            doc_excerpts: Mutex::new(HashMap::new()),
            video_proxies: Mutex::new(HashMap::new()),
            video_proxy_failures: Mutex::new(HashSet::new()),
            keyframes_by_id: Mutex::new(HashMap::new()),
            images_by_id: Mutex::new(HashMap::new()),
            audio_by_id: Mutex::new(HashMap::new()),
        })
    }
}

impl SolarisBackend for InMemBackend {
    fn list_projects(&self) -> BoxFuture<'_, Result<Vec<serde_json::Value>, AgentError>> {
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
        Box::pin(async { Err(AgentError::Backend("unused".into())) })
    }
    fn redo(&self, _id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
        Box::pin(async { Err(AgentError::Backend("unused".into())) })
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
            let mut g = self.engine.write().await;
            g.acquire_track_lock(&tid, aid, role)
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
            let mut g = self.engine.write().await;
            g.release_track_lock(&tid, &aid)
                .map(|_| ())
                .map_err(|e| AgentError::ToolError(e.to_string()))
        })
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
        mid: &str,
        _lang: Option<String>,
    ) -> BoxFuture<'_, Result<Vec<TranscriptWord>, AgentError>> {
        let mid = mid.to_string();
        Box::pin(async move {
            let _guard =
                InFlightGuard::enter(&self.transcribe_in_flight, &self.transcribe_max_in_flight);
            let delay = self
                .transcribe_delays_by_id
                .lock()
                .ok()
                .and_then(|m| m.get(&mid).copied())
                .unwrap_or(self.transcribe_delay);
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            self.transcribed
                .lock()
                .map_err(|_| AgentError::Backend("transcript log poisoned".into()))?
                .push(mid.clone());
            if self
                .transcribe_failures
                .lock()
                .map_err(|_| AgentError::Backend("failure set poisoned".into()))?
                .contains(&mid)
            {
                return Err(AgentError::Backend(format!("stt failed for {mid}")));
            }
            let words = self
                .transcribe_words
                .lock()
                .map_err(|_| AgentError::Backend("words map poisoned".into()))?
                .get(&mid)
                .cloned()
                .unwrap_or_default();
            Ok(words)
        })
    }
    fn extract_keyframes(
        &self,
        _pid: &str,
        mid: &str,
        _ts: Vec<f64>,
    ) -> BoxFuture<'_, Result<Vec<KeyframeResult>, AgentError>> {
        let mid = mid.to_string();
        Box::pin(async move {
            let _guard =
                InFlightGuard::enter(&self.media_prep_in_flight, &self.media_prep_max_in_flight);
            if !self.media_prep_delay.is_zero() {
                tokio::time::sleep(self.media_prep_delay).await;
            }
            let frames = self
                .keyframes_by_id
                .lock()
                .map_err(|_| AgentError::Backend("keyframes poisoned".into()))?
                .get(&mid)
                .cloned()
                .unwrap_or_default();
            Ok(frames)
        })
    }
    fn capture_preview_frame(
        &self,
        _pid: &str,
        _ts: f64,
    ) -> BoxFuture<'_, Result<CapturedFrame, AgentError>> {
        Box::pin(async { Err(AgentError::Backend("unused".into())) })
    }
    fn list_brands(&self) -> BoxFuture<'_, Result<Vec<BrandPlaybook>, AgentError>> {
        Box::pin(async { Ok(vec![self.brand.clone()]) })
    }
    fn get_brand(&self, _bid: &str) -> BoxFuture<'_, Result<BrandPlaybook, AgentError>> {
        Box::pin(async { Ok(self.brand.clone()) })
    }
    fn list_assets(&self) -> BoxFuture<'_, Result<Vec<SavedCodeAsset>, AgentError>> {
        Box::pin(async { Ok(self.assets.clone()) })
    }
    fn save_asset(&self, a: SavedCodeAsset) -> BoxFuture<'_, Result<SavedCodeAsset, AgentError>> {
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
    fn read_document_excerpt(
        &self,
        _pid: &str,
        mid: &str,
        _max_chars: usize,
    ) -> BoxFuture<'_, Result<Option<String>, AgentError>> {
        let mid = mid.to_string();
        Box::pin(async move {
            let _guard =
                InFlightGuard::enter(&self.media_prep_in_flight, &self.media_prep_max_in_flight);
            if !self.media_prep_delay.is_zero() {
                tokio::time::sleep(self.media_prep_delay).await;
            }
            *self
                .doc_read_counts
                .lock()
                .map_err(|_| AgentError::Backend("doc counts poisoned".into()))?
                .entry(mid.clone())
                .or_insert(0) += 1;
            Ok(self
                .doc_excerpts
                .lock()
                .map_err(|_| AgentError::Backend("doc excerpts poisoned".into()))?
                .get(&mid)
                .cloned())
        })
    }
    fn prepare_llm_video_proxy(
        &self,
        _pid: &str,
        mid: &str,
        _max_bytes: usize,
    ) -> BoxFuture<'_, Result<Option<String>, AgentError>> {
        let mid = mid.to_string();
        Box::pin(async move {
            let _guard =
                InFlightGuard::enter(&self.media_prep_in_flight, &self.media_prep_max_in_flight);
            if !self.media_prep_delay.is_zero() {
                tokio::time::sleep(self.media_prep_delay).await;
            }
            if self
                .video_proxy_failures
                .lock()
                .map_err(|_| AgentError::Backend("proxy failures poisoned".into()))?
                .contains(&mid)
            {
                return Err(AgentError::Backend(format!("proxy failed for {mid}")));
            }
            Ok(self
                .video_proxies
                .lock()
                .map_err(|_| AgentError::Backend("proxies poisoned".into()))?
                .get(&mid)
                .cloned()
                .flatten())
        })
    }
    fn read_media_image_base64(
        &self,
        _pid: &str,
        mid: &str,
    ) -> BoxFuture<'_, Result<Option<(String, String)>, AgentError>> {
        let mid = mid.to_string();
        Box::pin(async move {
            let _guard =
                InFlightGuard::enter(&self.media_prep_in_flight, &self.media_prep_max_in_flight);
            if !self.media_prep_delay.is_zero() {
                tokio::time::sleep(self.media_prep_delay).await;
            }
            Ok(self
                .images_by_id
                .lock()
                .map_err(|_| AgentError::Backend("images poisoned".into()))?
                .get(&mid)
                .cloned())
        })
    }
    fn read_media_audio_base64(
        &self,
        _pid: &str,
        mid: &str,
        _max_sec: f64,
    ) -> BoxFuture<'_, Result<Option<(String, String)>, AgentError>> {
        let mid = mid.to_string();
        Box::pin(async move {
            let _guard =
                InFlightGuard::enter(&self.media_prep_in_flight, &self.media_prep_max_in_flight);
            if !self.media_prep_delay.is_zero() {
                tokio::time::sleep(self.media_prep_delay).await;
            }
            Ok(self
                .audio_by_id
                .lock()
                .map_err(|_| AgentError::Backend("audio poisoned".into()))?
                .get(&mid)
                .cloned())
        })
    }
    fn emit_log(&self, entry: LogEntry) {
        if let Ok(mut logs) = self.logs.lock() {
            logs.push(entry);
        }
    }
}

pub(crate) fn offline_client() -> OpenRouterClient {
    OpenRouterClient::new(OpenRouterConfig::default())
}

pub(crate) fn stub_client(base_url: String) -> OpenRouterClient {
    OpenRouterClient::new(OpenRouterConfig {
        api_key: Some("test-key".to_string()),
        base_url,
        ..OpenRouterConfig::default()
    })
}

pub(crate) fn local_request(prompt: &str) -> SwarmRunRequest {
    SwarmRunRequest {
        prompt: prompt.to_string(),
        model_override: None,
        allow_local_fallback: true,
        max_turns_per_worker: Some(2),
        skip_qa: true,
        approved_plan: None,
        mode: SwarmRunMode::Auto,
        selected_clip_ids: Vec::new(),
        playhead_sec: None,
        conversation_history: Vec::new(),
    }
}

pub(crate) enum StubReply {
    Json(String),
    Stall,
}

pub(crate) fn chat_reply(content: &str) -> StubReply {
    StubReply::Json(
        json!({
            "id": "stub",
            "model": "stub/model",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": content },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2 }
        })
        .to_string(),
    )
}

/// Serves `POST` chat requests from `replies` in arrival order (the last reply repeats).
/// `GET` catalog requests get an empty model list and never consume a reply.
pub(crate) async fn spawn_openrouter_stub(replies: Vec<StubReply>) -> String {
    spawn_openrouter_stub_recording(replies).await.0
}

pub(crate) async fn spawn_openrouter_stub_recording(
    replies: Vec<StubReply>,
) -> (String, Arc<Mutex<Vec<String>>>) {
    assert!(!replies.is_empty(), "stub needs at least one reply");
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind openrouter stub");
    let addr = listener.local_addr().expect("stub address");
    let replies = Arc::new(replies);
    let chat_calls = Arc::new(AtomicUsize::new(0));
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let recorded_out = Arc::clone(&recorded);
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let replies = Arc::clone(&replies);
            let chat_calls = Arc::clone(&chat_calls);
            let recorded = Arc::clone(&recorded);
            tokio::spawn(async move {
                serve_connection(socket, &replies, &chat_calls, &recorded).await
            });
        }
    });
    (format!("http://{addr}"), recorded_out)
}

async fn serve_connection(
    mut socket: TcpStream,
    replies: &[StubReply],
    chat_calls: &AtomicUsize,
    recorded: &Mutex<Vec<String>>,
) {
    let request = read_request(&mut socket).await;
    if request.starts_with("GET ") {
        write_response(&mut socket, r#"{"data":[]}"#).await;
        return;
    }
    if let Some(pos) = request.find("\r\n\r\n")
        && let Ok(mut bodies) = recorded.lock()
    {
        bodies.push(request[pos + 4..].to_string());
    }
    let index = chat_calls
        .fetch_add(1, Ordering::SeqCst)
        .min(replies.len() - 1);
    match &replies[index] {
        StubReply::Json(body) => write_response(&mut socket, body).await,
        StubReply::Stall => std::future::pending::<()>().await,
    }
}

async fn read_request(socket: &mut TcpStream) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = match socket.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        buf.extend_from_slice(&chunk[..read]);
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
            let body_len = head
                .lines()
                .find_map(|line| {
                    line.strip_prefix("content-length:")
                        .and_then(|v| v.trim().parse::<usize>().ok())
                })
                .unwrap_or(0);
            if buf.len() >= end + 4 + body_len {
                break;
            }
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

async fn write_response(socket: &mut TcpStream, body: &str) {
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = socket.write_all(head.as_bytes()).await;
    let _ = socket.write_all(body.as_bytes()).await;
    let _ = socket.shutdown().await;
}
