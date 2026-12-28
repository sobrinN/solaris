use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::SystemTime;

use axum::body::Bytes;
use axum::extract::ws::Utf8Bytes;
use axum::http::StatusCode;
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD};
use chrono::{DateTime, Duration, Utc};
use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};
use solaris_agent_runtime::{
    AgentError, ModelAdvisor, OpenRouterClient, OpenRouterConfig, lint_gfx_html,
};
use solaris_mcp_server::McpSessionStore;
use tokio::sync::{Mutex, Notify, RwLock, Semaphore, broadcast, watch};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use solaris_core_ir::{
    BrandPlaybook, BrandReferenceKind, BrandTokens, ClipKind, EngineEvent, EngineEventEnvelope,
    ExportJobStatus, LogEntry, LogLevel, Project, ProjectEngine, SavedCodeAsset, SwarmRunStatus,
    TimelineCommand, load_project, save_project_atomic, starter_code_assets,
};
use solaris_media_engine::{
    AssetStorage, BrandFontData, CdpAuditSessionPool, CdpAuditSessionPoolConfig,
    DEFAULT_CDP_AUDIT_IDLE_TTL_SECS, DEFAULT_CDP_AUDIT_POOL_MAX_SESSIONS_CAP, LocalFsStorage,
    MAX_CDP_AUDIT_POOL_SESSIONS, MediaError, MediaToolchain, S3Storage, S3StorageConfig,
    ToolchainCapabilities, parse_cube_file,
};

const MAX_EPHEMERAL_TOKENS: usize = 256;
const MAX_GFX_SANDBOX_TOKENS: usize = 512;
const GFX_SANDBOX_TOKEN_TTL_SECS: u64 = 300;
const MAX_GFX_SANDBOXES: usize = 128;
const MAX_LOG_ENTRIES: usize = 500;
const MAX_LOG_DETAILS_CHARS: usize = 12_000;
pub const MAX_GFX_SANDBOX_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_GFX_SANDBOX_TOTAL_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_BRAND_FONT_BYTES: u64 = 8 * 1024 * 1024;
pub const MAX_BRAND_FONT_CACHE_ENTRIES: usize = 32;
pub const MAX_BRAND_FONT_CACHE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_BRAND_LUT_CACHE_ENTRIES: usize = 16;
pub const MAX_BRAND_LUT_CACHE_BYTES: usize = 64 * 1024 * 1024;
const DEFAULT_MAX_CONCURRENT_EXPORTS: usize = 2;
const DEFAULT_MAX_CONCURRENT_ANALYSIS: usize = 4;
const DEFAULT_MAX_CONCURRENT_PROXIES: usize = 2;
pub const DEFAULT_BATCH_RESOLVE_CONCURRENCY: usize = 6;
pub const DEFAULT_BATCH_SYNC_CONCURRENCY: usize = 6;
const MAX_CONCURRENT_EXPORTS_LIMIT: usize = 16;
const MAX_CONCURRENT_ANALYSIS_LIMIT: usize = 16;
const MAX_CONCURRENT_PROXIES_LIMIT: usize = 8;
const MAX_GFX_AUDIT_IDLE_TTL_SECS: usize = 3600;
const AGENT_CREDENTIALS_FILE: &str = "agent_credentials.json";
const DISMISSED_STARTERS_FILE: &str = ".dismissed_starters.json";
const MAX_BATCH_COMMANDS: usize = 256;
const DEFAULT_PROJECT_PERSIST_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(250);
const DEFAULT_PROJECT_PERSIST_MAX_WAIT: std::time::Duration = std::time::Duration::from_secs(2);
const DEFAULT_WHISPER_MODEL_CACHE_TTL_MS: u64 = 5_000;

fn parse_concurrency_limit(raw: Option<&str>, default: usize, max: usize) -> usize {
    raw.and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .map(|n| n.min(max))
        .unwrap_or(default)
}

fn default_max_concurrent_gfx_audits() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .clamp(1, DEFAULT_CDP_AUDIT_POOL_MAX_SESSIONS_CAP)
}

fn load_dismissed_starters(assets_dir: &Path) -> (HashSet<String>, Option<String>) {
    let path = assets_dir.join(DISMISSED_STARTERS_FILE);
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(_) => return (HashSet::new(), None),
    };
    match serde_json::from_str::<Vec<String>>(&raw) {
        Ok(ids) => (ids.into_iter().collect(), None),
        Err(err) => {
            let unix = Utc::now().timestamp();
            let backup_name = format!(".dismissed_starters.corrupt-{unix}.json");
            let backup_path = assets_dir.join(&backup_name);
            let moved = fs::rename(&path, &backup_path).is_ok();
            let warning = if moved {
                format!(
                    "Corrupt {DISMISSED_STARTERS_FILE} moved to {backup_name}; continuing with empty dismissed-starters list: {err}"
                )
            } else {
                format!(
                    "Corrupt {DISMISSED_STARTERS_FILE} could not be renamed to {backup_name}; continuing with empty dismissed-starters list: {err}"
                )
            };
            (HashSet::new(), Some(warning))
        }
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct PersistedAgentCredentials {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    openrouter_api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default_model: Option<String>,
}

#[derive(Clone)]
pub struct MediaTicketEntry {
    pub expires_at: DateTime<Utc>,
    pub session_id_digest: Option<[u8; 32]>,
}

#[derive(Clone)]
pub struct GfxSandboxTokenEntry {
    pub sandbox_id: String,
    pub expires_at: DateTime<Utc>,
    pub session_id_digest: Option<[u8; 32]>,
}

#[derive(Clone)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub workspace_dir: PathBuf,
    pub allow_external_media_reads: bool,
    pub auth_token: Option<String>,
    pub openrouter_api_key: Option<String>,
    pub s3_config: Option<S3StorageConfig>,
    pub static_dir: Option<PathBuf>,
    pub cors_origins: Vec<String>,
}

impl std::fmt::Debug for ServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("workspace_dir", &self.workspace_dir)
            .field(
                "allow_external_media_reads",
                &self.allow_external_media_reads,
            )
            .field(
                "auth_token",
                &self.auth_token.as_ref().map(|_| "<redacted>"),
            )
            .field(
                "openrouter_api_key",
                &self.openrouter_api_key.as_ref().map(|_| "<redacted>"),
            )
            .field(
                "s3_config",
                &self.s3_config.as_ref().map(|_| "<configured>"),
            )
            .field("static_dir", &self.static_dir)
            .field("cors_origins", &self.cors_origins)
            .finish()
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_string(),
            port: 41731,
            workspace_dir: PathBuf::from(".solaris-data"),
            allow_external_media_reads: true,
            auth_token: None,
            openrouter_api_key: None,
            s3_config: None,
            static_dir: None,
            cors_origins: Vec::new(),
        }
    }
}

pub struct ProjectPersistState {
    pub last_revision: Option<u64>,
    pub deleted: bool,
    pub pending: Option<Arc<Project>>,
    pub first_dirty_at: Option<tokio::time::Instant>,
    pub last_dirty_at: Option<tokio::time::Instant>,
    pub worker_active: bool,
    pub flush_requested: bool,
    pub in_flight_write: bool,
    pub notify: Arc<Notify>,
    pub flushed_tx: watch::Sender<u64>,
    pub io_lock: Arc<Mutex<()>>,
}

impl Default for ProjectPersistState {
    fn default() -> Self {
        let (flushed_tx, _flushed_rx) = watch::channel(0u64);
        Self {
            last_revision: None,
            deleted: false,
            pending: None,
            first_dirty_at: None,
            last_dirty_at: None,
            worker_active: false,
            flush_requested: false,
            in_flight_write: false,
            notify: Arc::new(Notify::new()),
            flushed_tx,
            io_lock: Arc::new(Mutex::new(())),
        }
    }
}

impl std::fmt::Debug for ProjectPersistState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectPersistState")
            .field("last_revision", &self.last_revision)
            .field("deleted", &self.deleted)
            .field("has_pending", &self.pending.is_some())
            .field("worker_active", &self.worker_active)
            .field("flush_requested", &self.flush_requested)
            .field("in_flight_write", &self.in_flight_write)
            .finish()
    }
}

pub struct BrandPersistState {
    pub last_revision: Option<u64>,
    pub pending: Option<(u64, Arc<BrandPlaybook>)>,
    pub first_dirty_at: Option<tokio::time::Instant>,
    pub last_dirty_at: Option<tokio::time::Instant>,
    pub worker_active: bool,
    pub flush_requested: bool,
    pub in_flight_write: bool,
    pub notify: Arc<Notify>,
    pub flushed_tx: watch::Sender<u64>,
    pub io_lock: Arc<Mutex<()>>,
}

impl Default for BrandPersistState {
    fn default() -> Self {
        let (flushed_tx, _flushed_rx) = watch::channel(0u64);
        Self {
            last_revision: None,
            pending: None,
            first_dirty_at: None,
            last_dirty_at: None,
            worker_active: false,
            flush_requested: false,
            in_flight_write: false,
            notify: Arc::new(Notify::new()),
            flushed_tx,
            io_lock: Arc::new(Mutex::new(())),
        }
    }
}

impl std::fmt::Debug for BrandPersistState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrandPersistState")
            .field("last_revision", &self.last_revision)
            .field("pending_revision", &self.pending.as_ref().map(|(r, _)| *r))
            .field("worker_active", &self.worker_active)
            .field("flush_requested", &self.flush_requested)
            .field("in_flight_write", &self.in_flight_write)
            .finish()
    }
}

#[derive(Clone)]
pub struct AppState {
    pub inner: Arc<AppStateInner>,
}

/// Pre-serialized WebSocket broadcast frame paired with routing metadata so
/// `AppState::emit` serializes each `EngineEventEnvelope` once and every
/// connected WebSocket subscriber forwards the shared frame without cloning
/// `Project` or re-running `serde_json::to_string`.
#[derive(Debug, Clone)]
pub struct BroadcastEvent {
    pub project_id: Option<String>,
    pub json: Utf8Bytes,
}

impl BroadcastEvent {
    pub fn from_envelope(envelope: &EngineEventEnvelope) -> Result<Self, serde_json::Error> {
        let project_id = envelope.payload.routing_project_id().map(str::to_string);
        let serialized = serde_json::to_string(envelope)?;
        Ok(Self {
            project_id,
            json: Utf8Bytes::from(serialized),
        })
    }

    pub fn matches_project(&self, filter: Option<&str>) -> bool {
        match (filter, self.project_id.as_deref()) {
            (Some(f), Some(pid)) => pid == f,
            _ => true,
        }
    }

    pub fn as_str(&self) -> &str {
        self.json.as_str()
    }

    #[cfg(test)]
    pub(crate) fn decode_envelope(&self) -> Result<EngineEventEnvelope, serde_json::Error> {
        serde_json::from_str(self.json.as_str())
    }
}

/// Per-project sequencer that preserves strict commit order and monotonic
/// commit timestamps when WebSocket JSON serialization runs outside
/// `projects.write().await`.
#[derive(Debug, Default)]
pub struct ProjectEventSequencer {
    next_ticket: u64,
    next_to_publish: u64,
    last_timestamp: Option<DateTime<Utc>>,
    pending: BTreeMap<u64, Option<Arc<BroadcastEvent>>>,
}

/// Reservation token acquired under `projects.write().await` so JSON
/// serialization can run after dropping the global projects write lock while
/// still delivering frames to `events_tx` in exact commit order.
pub struct ProjectEmitTicket {
    state: AppState,
    sequencer: Arc<std::sync::Mutex<ProjectEventSequencer>>,
    seq: u64,
    timestamp: DateTime<Utc>,
    completed: bool,
}

impl ProjectEmitTicket {
    pub fn emit(mut self, event: EngineEvent) {
        let broadcast_event = if self.state.inner.events_tx.receiver_count() == 0 {
            None
        } else {
            let envelope = EngineEventEnvelope {
                timestamp: self.timestamp,
                payload: event,
            };
            match BroadcastEvent::from_envelope(&envelope) {
                Ok(ev) => {
                    self.state
                        .inner
                        .ws_json_serializations
                        .fetch_add(1, Ordering::Relaxed);
                    Some(Arc::new(ev))
                }
                Err(err) => {
                    tracing::error!("failed to serialize engine event for broadcast: {err}");
                    None
                }
            }
        };
        self.finish(broadcast_event);
    }

    fn finish(&mut self, event: Option<Arc<BroadcastEvent>>) {
        if self.completed {
            return;
        }
        self.completed = true;
        let mut guard = self.sequencer.lock().unwrap_or_else(|e| e.into_inner());
        guard.pending.insert(self.seq, event);
        loop {
            let next = guard.next_to_publish;
            let Some(ready) = guard.pending.remove(&next) else {
                break;
            };
            guard.next_to_publish = next.wrapping_add(1);
            if let Some(broadcast_event) = ready {
                let _ = self.state.inner.events_tx.send(broadcast_event);
            }
        }
    }
}

impl Drop for ProjectEmitTicket {
    fn drop(&mut self) {
        if !self.completed {
            self.finish(None);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProjectPersistMode {
    None,
    Debounced,
    Immediate,
}

#[derive(Debug)]
pub(crate) enum ProjectMutationError {
    NotFound(String),
    Core(solaris_core_ir::CoreError),
}

impl ProjectMutationError {
    pub(crate) fn into_http_error(self) -> (StatusCode, String) {
        match self {
            Self::NotFound(id) => (StatusCode::NOT_FOUND, format!("project '{id}' not found")),
            Self::Core(err) => map_core_error(err),
        }
    }

    pub(crate) fn into_agent_error(self) -> AgentError {
        match self {
            Self::NotFound(id) => AgentError::ToolError(format!("project '{id}' not found")),
            Self::Core(err) => AgentError::ToolError(err.to_string()),
        }
    }
}

impl From<ProjectMutationError> for (StatusCode, String) {
    fn from(err: ProjectMutationError) -> Self {
        err.into_http_error()
    }
}

impl From<ProjectMutationError> for AgentError {
    fn from(err: ProjectMutationError) -> Self {
        err.into_agent_error()
    }
}

#[derive(Debug, Clone)]
pub struct CachedBrandFontFile {
    pub resolved_path: PathBuf,
    pub len: u64,
    pub modified: Option<SystemTime>,
    pub data: BrandFontData,
}

#[derive(Debug, Clone)]
pub struct CachedBrandFonts {
    pub brand_id: String,
    pub font_refs: Vec<(String, String)>,
    pub files: Vec<CachedBrandFontFile>,
    pub approx_bytes: usize,
}

#[derive(Debug)]
pub struct BrandFontCache {
    entries: VecDeque<Arc<CachedBrandFonts>>,
    total_bytes: usize,
    max_entries: usize,
    max_bytes: usize,
    generation: u64,
}

impl BrandFontCache {
    pub fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            total_bytes: 0,
            max_entries: max_entries.max(1),
            max_bytes,
            generation: 0,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn peek(&self, brand_id: &str) -> Option<Arc<CachedBrandFonts>> {
        self.entries
            .iter()
            .find(|e| e.brand_id == brand_id)
            .cloned()
    }

    pub fn touch(&mut self, brand_id: &str) {
        if let Some(pos) = self.entries.iter().position(|e| e.brand_id == brand_id)
            && let Some(entry) = self.entries.remove(pos)
        {
            self.entries.push_back(entry);
        }
    }

    pub fn invalidate(&mut self, brand_id: &str) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(pos) = self.entries.iter().position(|e| e.brand_id == brand_id)
            && let Some(removed) = self.entries.remove(pos)
        {
            self.total_bytes = self.total_bytes.saturating_sub(removed.approx_bytes);
        }
    }

    pub fn insert(&mut self, entry: CachedBrandFonts, expected_generation: u64) {
        if self.generation != expected_generation {
            return;
        }
        if entry.approx_bytes > self.max_bytes {
            // Do not cache an oversized brand payload that exceeds the global byte budget.
            return;
        }
        if let Some(pos) = self
            .entries
            .iter()
            .position(|e| e.brand_id == entry.brand_id)
            && let Some(existing) = self.entries.remove(pos)
        {
            self.total_bytes = self.total_bytes.saturating_sub(existing.approx_bytes);
        }
        let incoming_bytes = entry.approx_bytes;
        while self.entries.len() >= self.max_entries
            || (!self.entries.is_empty()
                && self.total_bytes.saturating_add(incoming_bytes) > self.max_bytes)
        {
            if let Some(evicted) = self.entries.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.approx_bytes);
            } else {
                break;
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(incoming_bytes);
        self.entries.push_back(Arc::new(entry));
    }
}

#[derive(Debug, Clone)]
pub struct CachedBrandLut {
    pub brand_id: String,
    pub lut_path: String,
    pub resolved_path: PathBuf,
    pub len: u64,
    pub modified: Option<SystemTime>,
    pub json_bytes: Bytes,
    pub etag: String,
    pub approx_bytes: usize,
}

#[derive(Debug)]
pub struct BrandLutCache {
    entries: VecDeque<Arc<CachedBrandLut>>,
    total_bytes: usize,
    max_entries: usize,
    max_bytes: usize,
    generation: u64,
}

impl BrandLutCache {
    pub fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            total_bytes: 0,
            max_entries: max_entries.max(1),
            max_bytes,
            generation: 0,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn peek(&self, brand_id: &str) -> Option<Arc<CachedBrandLut>> {
        self.entries
            .iter()
            .find(|e| e.brand_id == brand_id)
            .cloned()
    }

    pub fn touch(&mut self, brand_id: &str) {
        if let Some(pos) = self.entries.iter().position(|e| e.brand_id == brand_id)
            && let Some(entry) = self.entries.remove(pos)
        {
            self.entries.push_back(entry);
        }
    }

    pub fn invalidate(&mut self, brand_id: &str) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(pos) = self.entries.iter().position(|e| e.brand_id == brand_id)
            && let Some(removed) = self.entries.remove(pos)
        {
            self.total_bytes = self.total_bytes.saturating_sub(removed.approx_bytes);
        }
    }

    pub fn insert(&mut self, entry: CachedBrandLut, expected_generation: u64) {
        if self.generation != expected_generation {
            return;
        }
        if entry.approx_bytes > self.max_bytes {
            // Do not cache an oversized brand LUT payload that exceeds the global byte budget.
            return;
        }
        if let Some(pos) = self
            .entries
            .iter()
            .position(|e| e.brand_id == entry.brand_id)
            && let Some(existing) = self.entries.remove(pos)
        {
            self.total_bytes = self.total_bytes.saturating_sub(existing.approx_bytes);
        }
        let incoming_bytes = entry.approx_bytes;
        while self.entries.len() >= self.max_entries
            || (!self.entries.is_empty()
                && self.total_bytes.saturating_add(incoming_bytes) > self.max_bytes)
        {
            if let Some(evicted) = self.entries.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.approx_bytes);
            } else {
                break;
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(incoming_bytes);
        self.entries.push_back(Arc::new(entry));
    }
}

fn default_brand_tokens() -> BrandTokens {
    BrandTokens {
        bg: "#080404".into(),
        surface: "#1A0E0E".into(),
        ink: "#F7F5EF".into(),
        accent: "#F05A00".into(),
        accent_secondary: "#F7B733".into(),
        font_display: "Sora".into(),
        font_body: "Sora".into(),
    }
}

#[derive(Clone, Debug)]
pub struct CachedWhisperModel {
    pub path: Option<PathBuf>,
    pub checked_at: std::time::Instant,
}

#[derive(Clone, Debug)]
pub struct ProjectCanonicalPathsEntry {
    pub revision: u64,
    pub project_ptr: usize,
    pub canonical_paths: HashSet<PathBuf>,
}

pub struct AppStateInner {
    pub workspace_dir: PathBuf,
    pub projects: RwLock<HashMap<String, ProjectEngine>>,
    pub media_canonical_path_cache: RwLock<HashMap<String, ProjectCanonicalPathsEntry>>,
    pub media_canonicalize_calls: AtomicU64,
    pub brands: RwLock<HashMap<String, BrandPlaybook>>,
    pub brand_font_cache: RwLock<BrandFontCache>,
    pub brand_font_disk_loads: AtomicU64,
    pub brand_lut_cache: RwLock<BrandLutCache>,
    pub brand_lut_disk_loads: AtomicU64,
    pub whisper_model_cache: RwLock<Option<CachedWhisperModel>>,
    pub whisper_model_refresh_lock: Mutex<()>,
    pub whisper_model_discovery_scans: AtomicU64,
    pub whisper_model_cache_ttl_ms: AtomicU64,
    pub assets: RwLock<HashMap<String, SavedCodeAsset>>,
    /// Built-in starter GFX IDs the user deleted; persisted so restarts never resurrect them.
    pub dismissed_starters: RwLock<HashSet<String>>,
    pub export_jobs: RwLock<HashMap<String, ExportJobStatus>>,
    pub export_cancels: RwLock<HashMap<String, CancellationToken>>,
    pub swarm_runs: RwLock<HashMap<String, SwarmRunStatus>>,
    pub swarm_cancels: RwLock<HashMap<String, CancellationToken>>,
    pub background_tasks: std::sync::Mutex<HashMap<u64, tokio::task::JoinHandle<()>>>,
    pub bg_task_seq: AtomicU64,
    pub media_tickets: RwLock<HashMap<[u8; 32], MediaTicketEntry>>,
    pub gfx_sandbox_tokens: RwLock<HashMap<[u8; 32], GfxSandboxTokenEntry>>,
    pub sessions: RwLock<HashMap<[u8; 32], DateTime<Utc>>>,
    pub gfx_sandboxes: RwLock<VecDeque<(String, String)>>,
    pub logs: std::sync::RwLock<VecDeque<LogEntry>>,
    pub project_persist_locks: std::sync::Mutex<HashMap<String, Arc<Mutex<ProjectPersistState>>>>,
    pub project_event_sequencers:
        std::sync::Mutex<HashMap<String, Arc<std::sync::Mutex<ProjectEventSequencer>>>>,
    pub persist_debounce: std::time::Duration,
    pub persist_max_wait: std::time::Duration,
    pub project_disk_flushes: AtomicU64,
    pub brand_persist_locks: std::sync::Mutex<HashMap<String, Arc<Mutex<BrandPersistState>>>>,
    pub brand_revisions: std::sync::Mutex<HashMap<String, u64>>,
    pub brand_disk_flushes: AtomicU64,
    pub asset_persist_lock: Mutex<()>,
    pub dismissed_starters_writes: AtomicU64,
    pub last_bulk_asset_persist_lock_hold_ns: AtomicU64,
    pub credentials_persist_lock: Mutex<()>,
    pub export_semaphore: Arc<Semaphore>,
    pub analysis_semaphore: Arc<Semaphore>,
    pub proxy_semaphore: Arc<Semaphore>,
    pub cdp_audit_pool: Arc<CdpAuditSessionPool>,
    cdp_audit_reaper_started: AtomicBool,
    pub shutdown: CancellationToken,
    pub storage: Arc<dyn AssetStorage>,
    pub toolchain: MediaToolchain,
    pub capabilities: ToolchainCapabilities,
    pub openrouter: OpenRouterClient,
    pub model_advisor: Arc<ModelAdvisor>,
    pub mcp_sessions: Arc<McpSessionStore>,
    pub events_tx: broadcast::Sender<Arc<BroadcastEvent>>,
    pub ws_json_serializations: AtomicU64,
    pub auth_token: Option<String>,
    pub is_loopback: bool,
    pub cors_origins: Vec<String>,
    pub static_dir: Option<PathBuf>,
}

impl AppState {
    pub fn initialize(config: &ServerConfig) -> std::io::Result<Self> {
        let toolchain = MediaToolchain::from_env();
        let max_concurrent_analysis = parse_concurrency_limit(
            std::env::var("SOLARIS_MAX_CONCURRENT_ANALYSIS")
                .ok()
                .as_deref(),
            DEFAULT_MAX_CONCURRENT_ANALYSIS,
            MAX_CONCURRENT_ANALYSIS_LIMIT,
        );
        let max_concurrent_proxies = parse_concurrency_limit(
            std::env::var("SOLARIS_MAX_CONCURRENT_PROXIES")
                .ok()
                .as_deref(),
            DEFAULT_MAX_CONCURRENT_PROXIES,
            MAX_CONCURRENT_PROXIES_LIMIT,
        );
        let max_concurrent_gfx_audits = parse_concurrency_limit(
            std::env::var("SOLARIS_MAX_CONCURRENT_GFX_AUDITS")
                .ok()
                .as_deref(),
            default_max_concurrent_gfx_audits(),
            MAX_CDP_AUDIT_POOL_SESSIONS,
        );
        let gfx_audit_idle_ttl_secs = parse_concurrency_limit(
            std::env::var("SOLARIS_GFX_AUDIT_IDLE_TTL_SECS")
                .ok()
                .as_deref(),
            DEFAULT_CDP_AUDIT_IDLE_TTL_SECS as usize,
            MAX_GFX_AUDIT_IDLE_TTL_SECS,
        ) as u64;
        let cdp_audit_pool_config = CdpAuditSessionPoolConfig {
            max_sessions: max_concurrent_gfx_audits,
            idle_ttl: std::time::Duration::from_secs(gfx_audit_idle_ttl_secs),
            ..CdpAuditSessionPoolConfig::default()
        };
        Self::initialize_inner(
            config,
            toolchain,
            max_concurrent_analysis,
            max_concurrent_proxies,
            None,
            cdp_audit_pool_config,
        )
    }

    #[cfg(test)]
    pub(crate) fn initialize_with_test_overrides(
        config: &ServerConfig,
        toolchain: MediaToolchain,
        max_concurrent_analysis: usize,
        max_concurrent_proxies: usize,
    ) -> std::io::Result<Self> {
        Self::initialize_inner(
            config,
            toolchain,
            max_concurrent_analysis.clamp(1, MAX_CONCURRENT_ANALYSIS_LIMIT),
            max_concurrent_proxies.clamp(1, MAX_CONCURRENT_PROXIES_LIMIT),
            None,
            CdpAuditSessionPoolConfig::default(),
        )
    }

    #[cfg(test)]
    pub(crate) fn initialize_with_test_storage(
        config: &ServerConfig,
        storage: Arc<dyn AssetStorage>,
    ) -> std::io::Result<Self> {
        let toolchain = MediaToolchain::from_env();
        Self::initialize_inner(
            config,
            toolchain,
            DEFAULT_MAX_CONCURRENT_ANALYSIS,
            DEFAULT_MAX_CONCURRENT_PROXIES,
            Some(storage),
            CdpAuditSessionPoolConfig::default(),
        )
    }

    #[cfg(test)]
    pub(crate) fn initialize_with_cdp_audit_pool_config(
        config: &ServerConfig,
        toolchain: MediaToolchain,
        cdp_audit_pool_config: CdpAuditSessionPoolConfig,
    ) -> std::io::Result<Self> {
        Self::initialize_inner(
            config,
            toolchain,
            DEFAULT_MAX_CONCURRENT_ANALYSIS,
            DEFAULT_MAX_CONCURRENT_PROXIES,
            None,
            cdp_audit_pool_config,
        )
    }

    fn initialize_inner(
        config: &ServerConfig,
        toolchain: MediaToolchain,
        max_concurrent_analysis: usize,
        max_concurrent_proxies: usize,
        storage_override: Option<Arc<dyn AssetStorage>>,
        cdp_audit_pool_config: CdpAuditSessionPoolConfig,
    ) -> std::io::Result<Self> {
        fs::create_dir_all(&config.workspace_dir)?;
        let workspace_dir = fs::canonicalize(&config.workspace_dir)
            .unwrap_or_else(|_| config.workspace_dir.clone());
        let projects_dir = workspace_dir.join("projects");
        let brands_dir = workspace_dir.join("brands");
        let assets_dir = workspace_dir.join("assets");
        let uploads_dir = workspace_dir.join("uploads");
        let brands_media_dir = workspace_dir.join("brands_media");
        let exports_dir = workspace_dir.join("exports");
        fs::create_dir_all(&projects_dir)?;
        fs::create_dir_all(&brands_dir)?;
        fs::create_dir_all(&assets_dir)?;
        fs::create_dir_all(&uploads_dir)?;
        fs::create_dir_all(&brands_media_dir)?;
        fs::create_dir_all(&exports_dir)?;

        let mut projects = HashMap::new();
        if let Ok(entries) = fs::read_dir(&projects_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) == Some("json") {
                    match load_project(&path) {
                        Ok(project) => {
                            projects.insert(project.id.clone(), ProjectEngine::new(project));
                        }
                        Err(err) => {
                            tracing::warn!(
                                path = %path.display(),
                                "skipping corrupted project JSON on startup: {err}"
                            );
                        }
                    }
                }
            }
        }

        let mut brands = HashMap::new();
        if let Ok(entries) = fs::read_dir(&brands_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) == Some("json") {
                    match fs::read_to_string(&path)
                        .map_err(|e| e.to_string())
                        .and_then(|raw| {
                            serde_json::from_str::<BrandPlaybook>(&raw).map_err(|e| e.to_string())
                        }) {
                        Ok(brand) => {
                            brands.insert(brand.id.clone(), brand);
                        }
                        Err(err) => {
                            tracing::warn!(
                                path = %path.display(),
                                "skipping corrupted brand JSON on startup: {err}"
                            );
                        }
                    }
                }
            }
        }
        if !brands.contains_key("solaris-default") {
            let default_brand = BrandPlaybook::solaris_default();
            let _ = save_json_atomic(
                &default_brand,
                &brands_dir.join(format!("{}.json", default_brand.id)),
            );
            brands.insert(default_brand.id.clone(), default_brand);
        }

        let mut assets = HashMap::new();
        if let Ok(entries) = fs::read_dir(&assets_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let is_hidden = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with('.'));
                if !is_hidden && path.extension().and_then(|e| e.to_str()) == Some("json") {
                    match fs::read_to_string(&path)
                        .map_err(|e| e.to_string())
                        .and_then(|raw| {
                            serde_json::from_str::<SavedCodeAsset>(&raw).map_err(|e| e.to_string())
                        }) {
                        Ok(asset) => {
                            assets.insert(asset.id.clone(), asset);
                        }
                        Err(err) => {
                            tracing::warn!(
                                path = %path.display(),
                                "skipping corrupted asset JSON on startup: {err}"
                            );
                        }
                    }
                }
            }
        }
        let (dismissed_starters, dismissed_starters_warning) = load_dismissed_starters(&assets_dir);
        for starter in starter_code_assets() {
            if !assets.contains_key(&starter.id) && !dismissed_starters.contains(&starter.id) {
                let _ =
                    save_json_atomic(&starter, &assets_dir.join(format!("{}.json", starter.id)));
                assets.insert(starter.id.clone(), starter);
            }
        }

        let capabilities = toolchain.detect_capabilities();
        let (events_tx, _) = broadcast::channel(2048);
        let storage: Arc<dyn AssetStorage> = match storage_override {
            Some(custom) => custom,
            None => match config.s3_config.clone() {
                Some(s3_cfg) => Arc::new(S3Storage::new(
                    s3_cfg,
                    &workspace_dir,
                    config.allow_external_media_reads,
                )),
                None => Arc::new(LocalFsStorage::new(
                    &workspace_dir,
                    config.allow_external_media_reads,
                )),
            },
        };
        let mut openrouter_cfg = OpenRouterConfig::from_env();
        let persisted_creds = load_persisted_credentials(&workspace_dir);
        if openrouter_cfg.api_key.is_none()
            && let Some(key) = persisted_creds
                .openrouter_api_key
                .as_deref()
                .map(str::trim)
                .filter(|k| !k.is_empty())
        {
            openrouter_cfg.api_key = Some(key.to_string());
        }
        if openrouter_cfg.default_model.is_none()
            && let Some(model) = persisted_creds
                .default_model
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty())
        {
            openrouter_cfg.default_model = Some(model.to_string());
        }
        if let Some(key) = config
            .openrouter_api_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
        {
            openrouter_cfg.api_key = Some(key.to_string());
        }
        let openrouter = OpenRouterClient::new(openrouter_cfg);
        let model_advisor = Arc::new(ModelAdvisor::new(openrouter.clone()));

        let max_concurrent_exports = parse_concurrency_limit(
            std::env::var("SOLARIS_MAX_CONCURRENT_EXPORTS")
                .ok()
                .as_deref(),
            DEFAULT_MAX_CONCURRENT_EXPORTS,
            MAX_CONCURRENT_EXPORTS_LIMIT,
        );

        let shutdown = CancellationToken::new();
        let cdp_audit_pool = Arc::new(CdpAuditSessionPool::new(
            cdp_audit_pool_config,
            shutdown.clone(),
        ));

        let state = Self {
            inner: Arc::new(AppStateInner {
                workspace_dir,
                projects: RwLock::new(projects),
                media_canonical_path_cache: RwLock::new(HashMap::new()),
                media_canonicalize_calls: AtomicU64::new(0),
                brands: RwLock::new(brands),
                brand_font_cache: RwLock::new(BrandFontCache::new(
                    MAX_BRAND_FONT_CACHE_ENTRIES,
                    MAX_BRAND_FONT_CACHE_BYTES,
                )),
                brand_font_disk_loads: AtomicU64::new(0),
                brand_lut_cache: RwLock::new(BrandLutCache::new(
                    MAX_BRAND_LUT_CACHE_ENTRIES,
                    MAX_BRAND_LUT_CACHE_BYTES,
                )),
                brand_lut_disk_loads: AtomicU64::new(0),
                whisper_model_cache: RwLock::new(None),
                whisper_model_refresh_lock: Mutex::new(()),
                whisper_model_discovery_scans: AtomicU64::new(0),
                whisper_model_cache_ttl_ms: AtomicU64::new(DEFAULT_WHISPER_MODEL_CACHE_TTL_MS),
                assets: RwLock::new(assets),
                dismissed_starters: RwLock::new(dismissed_starters),
                export_jobs: RwLock::new(HashMap::new()),
                export_cancels: RwLock::new(HashMap::new()),
                swarm_runs: RwLock::new(HashMap::new()),
                swarm_cancels: RwLock::new(HashMap::new()),
                background_tasks: std::sync::Mutex::new(HashMap::new()),
                bg_task_seq: AtomicU64::new(0),
                media_tickets: RwLock::new(HashMap::new()),
                gfx_sandbox_tokens: RwLock::new(HashMap::new()),
                sessions: RwLock::new(HashMap::new()),
                gfx_sandboxes: RwLock::new(VecDeque::new()),
                logs: std::sync::RwLock::new(VecDeque::with_capacity(MAX_LOG_ENTRIES)),
                project_persist_locks: std::sync::Mutex::new(HashMap::new()),
                project_event_sequencers: std::sync::Mutex::new(HashMap::new()),
                persist_debounce: DEFAULT_PROJECT_PERSIST_DEBOUNCE,
                persist_max_wait: DEFAULT_PROJECT_PERSIST_MAX_WAIT,
                project_disk_flushes: AtomicU64::new(0),
                brand_persist_locks: std::sync::Mutex::new(HashMap::new()),
                brand_revisions: std::sync::Mutex::new(HashMap::new()),
                brand_disk_flushes: AtomicU64::new(0),
                asset_persist_lock: Mutex::new(()),
                dismissed_starters_writes: AtomicU64::new(0),
                last_bulk_asset_persist_lock_hold_ns: AtomicU64::new(0),
                credentials_persist_lock: Mutex::new(()),
                export_semaphore: Arc::new(Semaphore::new(max_concurrent_exports)),
                analysis_semaphore: Arc::new(Semaphore::new(max_concurrent_analysis)),
                proxy_semaphore: Arc::new(Semaphore::new(max_concurrent_proxies)),
                cdp_audit_pool,
                cdp_audit_reaper_started: AtomicBool::new(false),
                shutdown,
                storage,
                toolchain,
                capabilities,
                openrouter,
                model_advisor,
                mcp_sessions: Arc::new(McpSessionStore::new()),
                events_tx,
                ws_json_serializations: AtomicU64::new(0),
                auth_token: config.auth_token.clone(),
                is_loopback: is_loopback_host(&config.host),
                cors_origins: config.cors_origins.clone(),
                static_dir: config
                    .static_dir
                    .as_ref()
                    .and_then(|p| fs::canonicalize(p).ok()),
            }),
        };
        if let Some(warning) = dismissed_starters_warning {
            state.push_log(LogEntry {
                id: Uuid::new_v4().to_string(),
                timestamp: Utc::now(),
                level: LogLevel::Warn,
                source: "assets".to_string(),
                project_id: None,
                run_id: None,
                agent_id: None,
                message: warning,
                details: None,
            });
        }
        state.ensure_cdp_audit_reaper_started();
        Ok(state)
    }

    pub(crate) fn ensure_cdp_audit_reaper_started(&self) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        if self
            .inner
            .cdp_audit_reaper_started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            drop(self.inner.cdp_audit_pool.spawn_reaper());
        }
    }

    pub async fn resolve_readable_path_async(
        &self,
        raw_path: String,
    ) -> Result<PathBuf, MediaError> {
        let storage = self.inner.storage.clone();
        tokio::task::spawn_blocking(move || storage.resolve_readable_path(&raw_path))
            .await
            .map_err(|e| MediaError::StorageError(format!("storage task error: {e}")))?
    }

    pub async fn resolve_readable_paths_concurrent<I, S>(
        &self,
        raw_paths: I,
        max_concurrency: usize,
    ) -> HashMap<String, Result<PathBuf, MediaError>>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut seen = HashSet::new();
        let mut unique_paths = Vec::new();
        for raw in raw_paths {
            let path = raw.into();
            if seen.insert(path.clone()) {
                unique_paths.push(path);
            }
        }

        if unique_paths.is_empty() {
            return HashMap::new();
        }

        if self.inner.storage.backend_kind() == "local_fs" || unique_paths.len() <= 1 {
            let storage = self.inner.storage.clone();
            let paths = Arc::new(unique_paths);
            let paths_bg = Arc::clone(&paths);
            return match tokio::task::spawn_blocking(move || {
                let mut results = HashMap::with_capacity(paths_bg.len());
                for path in paths_bg.iter() {
                    let res = storage.resolve_readable_path(path);
                    results.insert(path.clone(), res);
                }
                results
            })
            .await
            {
                Ok(results) => results,
                Err(err) => {
                    let msg = format!("storage task error: {err}");
                    paths
                        .iter()
                        .map(|p| (p.clone(), Err(MediaError::StorageError(msg.clone()))))
                        .collect()
                }
            };
        }

        let concurrency = if max_concurrency == 0 {
            DEFAULT_BATCH_RESOLVE_CONCURRENCY
        } else {
            max_concurrency
        }
        .min(unique_paths.len());
        let semaphore = Arc::new(Semaphore::new(concurrency));
        let mut join_set: JoinSet<(String, Result<PathBuf, MediaError>)> = JoinSet::new();

        for path in unique_paths {
            let storage = self.inner.storage.clone();
            let sem = Arc::clone(&semaphore);
            join_set.spawn(async move {
                let _permit = match sem.acquire_owned().await {
                    Ok(permit) => permit,
                    Err(_) => {
                        return (
                            path,
                            Err(MediaError::StorageError(
                                "storage resolution semaphore closed".to_string(),
                            )),
                        );
                    }
                };
                let path_for_blocking = path.clone();
                let res = tokio::task::spawn_blocking(move || {
                    storage.resolve_readable_path(&path_for_blocking)
                })
                .await
                .map_err(|e| MediaError::StorageError(format!("storage task error: {e}")))
                .and_then(|inner| inner);
                (path, res)
            });
        }

        let mut results = HashMap::with_capacity(join_set.len());
        while let Some(joined) = join_set.join_next().await {
            if let Ok((path, res)) = joined {
                results.insert(path, res);
            }
        }
        results
    }

    pub async fn sync_files_concurrent(
        &self,
        files: Vec<(String, PathBuf)>,
        max_concurrency: usize,
    ) -> Result<Vec<String>, MediaError> {
        if files.is_empty() {
            return Ok(Vec::new());
        }

        if self.inner.storage.backend_kind() == "local_fs" || files.len() <= 1 {
            let storage = self.inner.storage.clone();
            return tokio::task::spawn_blocking(move || {
                let mut synced = Vec::with_capacity(files.len());
                for (rel_key, local_path) in files {
                    synced.push(storage.sync_file(&rel_key, &local_path)?);
                }
                Ok(synced)
            })
            .await
            .map_err(|e| MediaError::StorageError(format!("storage task error: {e}")))?;
        }

        let total = files.len();
        let concurrency = if max_concurrency == 0 {
            DEFAULT_BATCH_SYNC_CONCURRENCY
        } else {
            max_concurrency
        }
        .min(total);
        let semaphore = Arc::new(Semaphore::new(concurrency));
        let mut join_set: JoinSet<(usize, Result<String, MediaError>)> = JoinSet::new();

        for (idx, (rel_key, local_path)) in files.into_iter().enumerate() {
            let storage = self.inner.storage.clone();
            let sem = Arc::clone(&semaphore);
            join_set.spawn(async move {
                let permit = match sem.acquire_owned().await {
                    Ok(permit) => permit,
                    Err(_) => {
                        return (
                            idx,
                            Err(MediaError::StorageError(
                                "storage sync semaphore closed".to_string(),
                            )),
                        );
                    }
                };
                // Keep `permit` inside the blocking closure so awaiting `acquire_many(concurrency)`
                // on abort guarantees every in-flight `sync_file` call has exited before local
                // staged files are cleaned up.
                let res = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    storage.sync_file(&rel_key, &local_path)
                })
                .await
                .map_err(|e| MediaError::StorageError(format!("storage task error: {e}")))
                .and_then(|inner| inner);
                (idx, res)
            });
        }

        let mut synced: Vec<Option<String>> = vec![None; total];
        while let Some(joined) = join_set.join_next().await {
            match joined {
                Ok((idx, Ok(synced_path))) => {
                    synced[idx] = Some(synced_path);
                }
                Ok((_idx, Err(err))) => {
                    join_set.abort_all();
                    while join_set.join_next().await.is_some() {}
                    let permits = u32::try_from(concurrency).unwrap_or(u32::MAX);
                    let _ = semaphore.acquire_many(permits).await;
                    return Err(err);
                }
                Err(join_err) => {
                    join_set.abort_all();
                    while join_set.join_next().await.is_some() {}
                    let permits = u32::try_from(concurrency).unwrap_or(u32::MAX);
                    let _ = semaphore.acquire_many(permits).await;
                    return Err(MediaError::StorageError(format!(
                        "storage sync task error: {join_err}"
                    )));
                }
            }
        }

        synced
            .into_iter()
            .enumerate()
            .map(|(idx, item)| {
                item.ok_or_else(|| {
                    MediaError::StorageError(format!("missing synced path for file index {idx}"))
                })
            })
            .collect()
    }

    pub async fn resolve_existing_readable_path_async(
        &self,
        raw_path: String,
    ) -> Result<PathBuf, MediaError> {
        let storage = self.inner.storage.clone();
        tokio::task::spawn_blocking(move || storage.resolve_existing_readable_path(&raw_path))
            .await
            .map_err(|e| MediaError::StorageError(format!("storage task error: {e}")))?
    }

    pub async fn validate_readable_paths_async(
        &self,
        raw_paths: Vec<String>,
    ) -> Result<(), MediaError> {
        if raw_paths.is_empty() {
            return Ok(());
        }
        let storage = self.inner.storage.clone();
        tokio::task::spawn_blocking(move || storage.validate_readable_paths(&raw_paths))
            .await
            .map_err(|e| MediaError::StorageError(format!("storage task error: {e}")))?
    }

    pub fn project_file_path(&self, project_id: &str) -> PathBuf {
        self.inner
            .workspace_dir
            .join("projects")
            .join(format!("{project_id}.json"))
    }

    pub fn spawn_background_task<F>(&self, fut: F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let task_id = self.inner.bg_task_seq.fetch_add(1, Ordering::Relaxed);
        let state_cleanup = self.clone();
        let handle = tokio::spawn(async move {
            struct TaskCleanupGuard {
                state: AppState,
                task_id: u64,
            }
            impl Drop for TaskCleanupGuard {
                fn drop(&mut self) {
                    if let Ok(mut tasks) = self.state.inner.background_tasks.lock() {
                        tasks.remove(&self.task_id);
                    }
                }
            }
            let _guard = TaskCleanupGuard {
                state: state_cleanup,
                task_id,
            };
            fut.await;
        });
        let mut tasks = self
            .inner
            .background_tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        tasks.retain(|_, h| !h.is_finished());
        if !handle.is_finished() {
            tasks.insert(task_id, handle);
        }
    }

    pub async fn cancel_all_active_jobs(&self) {
        self.inner.shutdown.cancel();
        {
            let cancels = self.inner.export_cancels.read().await;
            for tok in cancels.values() {
                tok.cancel();
            }
        }
        {
            let cancels = self.inner.swarm_cancels.read().await;
            for tok in cancels.values() {
                tok.cancel();
            }
        }
        let _ = self.inner.cdp_audit_pool.drain_async().await;
    }

    pub async fn wait_for_background_tasks(&self, timeout: std::time::Duration) {
        let handles: Vec<tokio::task::JoinHandle<()>> = {
            let mut tasks = self
                .inner
                .background_tasks
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            tasks.drain().map(|(_, h)| h).collect()
        };
        if handles.is_empty() {
            return;
        }
        let abort_handles: Vec<tokio::task::AbortHandle> =
            handles.iter().map(|h| h.abort_handle()).collect();
        let wait_all = async move {
            for handle in handles {
                let _ = handle.await;
            }
        };
        if tokio::time::timeout(timeout, wait_all).await.is_err() {
            tracing::warn!(
                "background tasks did not finish within {timeout:?}; aborting remaining tasks"
            );
            for ah in abort_handles {
                ah.abort();
            }
        }
    }

    pub fn project_disk_flushes(&self) -> u64 {
        self.inner.project_disk_flushes.load(Ordering::Relaxed)
    }

    pub fn project_persist_lock(&self, project_id: &str) -> Arc<Mutex<ProjectPersistState>> {
        let mut locks = self
            .inner
            .project_persist_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        locks
            .entry(project_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(ProjectPersistState::default())))
            .clone()
    }

    /// Records the latest dirty `Arc<Project>` snapshot for debounced background persistence
    /// without waiting for disk serialization or `file.sync_all()`.
    pub async fn enqueue_project_persist(
        &self,
        lock: Arc<Mutex<ProjectPersistState>>,
        project: Arc<Project>,
    ) {
        let now = tokio::time::Instant::now();
        let should_spawn = {
            let mut state = lock.lock().await;
            if state.deleted {
                return;
            }
            if state
                .last_revision
                .is_some_and(|last_rev| project.revision <= last_rev)
            {
                return;
            }
            let is_newer_than_pending = state
                .pending
                .as_ref()
                .is_none_or(|existing| project.revision > existing.revision);
            if is_newer_than_pending {
                state.pending = Some(project);
                state.last_dirty_at = Some(now);
                if state.first_dirty_at.is_none() {
                    state.first_dirty_at = Some(now);
                }
            }
            state.notify.notify_one();
            if !state.worker_active {
                state.worker_active = true;
                true
            } else {
                false
            }
        };

        if should_spawn {
            let state_bg = self.clone();
            self.spawn_background_task(async move {
                state_bg.run_project_persist_worker(lock).await;
            });
        }
    }

    async fn run_project_persist_worker(&self, lock: Arc<Mutex<ProjectPersistState>>) {
        enum WorkerAction {
            Exit,
            Sleep {
                until: tokio::time::Instant,
                notify: Arc<Notify>,
            },
            Write {
                project: Arc<Project>,
                io_lock: Arc<Mutex<()>>,
            },
        }

        let shutdown = self.inner.shutdown.clone();
        loop {
            let action = {
                let mut state = lock.lock().await;
                if state.deleted {
                    state.pending = None;
                    state.first_dirty_at = None;
                    state.last_dirty_at = None;
                    state.flush_requested = false;
                    state.worker_active = false;
                    state.flushed_tx.send_modify(|v| *v = v.wrapping_add(1));
                    WorkerAction::Exit
                } else {
                    if let Some(ref pending) = state.pending
                        && state
                            .last_revision
                            .is_some_and(|last_rev| pending.revision <= last_rev)
                    {
                        state.pending = None;
                        state.first_dirty_at = None;
                        state.last_dirty_at = None;
                    }

                    if state.pending.is_none() {
                        state.flush_requested = false;
                        state.worker_active = false;
                        state.flushed_tx.send_modify(|v| *v = v.wrapping_add(1));
                        WorkerAction::Exit
                    } else {
                        let now = tokio::time::Instant::now();
                        let last_dirty = state.last_dirty_at.unwrap_or(now);
                        let first_dirty = state.first_dirty_at.unwrap_or(now);
                        let target_deadline = (last_dirty + self.inner.persist_debounce)
                            .min(first_dirty + self.inner.persist_max_wait);

                        if state.flush_requested
                            || shutdown.is_cancelled()
                            || now >= target_deadline
                        {
                            let project = state.pending.take().expect("checked pending Some");
                            state.first_dirty_at = None;
                            state.last_dirty_at = None;
                            state.in_flight_write = true;
                            let io_lock = state.io_lock.clone();
                            WorkerAction::Write { project, io_lock }
                        } else {
                            WorkerAction::Sleep {
                                until: target_deadline,
                                notify: state.notify.clone(),
                            }
                        }
                    }
                }
            };

            match action {
                WorkerAction::Exit => return,
                WorkerAction::Sleep { until, notify } => {
                    tokio::select! {
                        _ = tokio::time::sleep_until(until) => {}
                        _ = notify.notified() => {}
                        _ = shutdown.cancelled() => {}
                    }
                }
                WorkerAction::Write { project, io_lock } => {
                    // Hold only the per-project I/O lock across spawn_blocking so new mutations
                    // can update `ProjectPersistState` without blocking on disk fsync.
                    let _io_guard = io_lock.lock().await;
                    let should_write = {
                        let state = lock.lock().await;
                        !state.deleted
                            && !state
                                .last_revision
                                .is_some_and(|last_rev| project.revision <= last_rev)
                    };

                    if should_write {
                        let path = self.project_file_path(&project.id);
                        let project_id = project.id.clone();
                        let revision = project.revision;
                        let res = tokio::task::spawn_blocking(move || {
                            save_project_atomic(project.as_ref(), &path)
                        })
                        .await;
                        let mut state = lock.lock().await;
                        state.in_flight_write = false;
                        match res {
                            Ok(Ok(())) => {
                                self.inner
                                    .project_disk_flushes
                                    .fetch_add(1, Ordering::Relaxed);
                                if !state.deleted {
                                    state.last_revision = Some(
                                        state
                                            .last_revision
                                            .map_or(revision, |prev| prev.max(revision)),
                                    );
                                    if state
                                        .pending
                                        .as_ref()
                                        .is_some_and(|p| p.revision <= revision)
                                    {
                                        state.pending = None;
                                        state.first_dirty_at = None;
                                        state.last_dirty_at = None;
                                    }
                                }
                            }
                            Ok(Err(err)) => {
                                tracing::error!(
                                    project_id = %project_id,
                                    "failed to persist project in background: {err}"
                                );
                            }
                            Err(err) => {
                                tracing::error!(
                                    project_id = %project_id,
                                    "background project persist task failed: {err}"
                                );
                            }
                        }
                        if state.pending.is_none() || state.deleted {
                            state.flush_requested = false;
                            state.flushed_tx.send_modify(|v| *v = v.wrapping_add(1));
                        }
                    } else {
                        let mut state = lock.lock().await;
                        state.in_flight_write = false;
                        if state.pending.is_none() || state.deleted {
                            state.flush_requested = false;
                            state.flushed_tx.send_modify(|v| *v = v.wrapping_add(1));
                        }
                    }
                }
            }
        }
    }

    async fn flush_project_with_lock(&self, lock: Arc<Mutex<ProjectPersistState>>) {
        loop {
            let (mut rx, should_spawn) = {
                let mut state = lock.lock().await;
                if state.deleted || (state.pending.is_none() && !state.in_flight_write) {
                    return;
                }
                state.flush_requested = true;
                let should_spawn = if !state.worker_active && state.pending.is_some() {
                    state.worker_active = true;
                    true
                } else {
                    false
                };
                state.notify.notify_one();
                (state.flushed_tx.subscribe(), should_spawn)
            };
            if should_spawn {
                let state_bg = self.clone();
                let lock_bg = lock.clone();
                self.spawn_background_task(async move {
                    state_bg.run_project_persist_worker(lock_bg).await;
                });
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
    }

    /// Flushes any pending or in-flight background persistence for a single project.
    pub async fn flush_project(&self, project_id: &str) {
        let lock = {
            let locks = self
                .inner
                .project_persist_locks
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            locks.get(project_id).cloned()
        };
        if let Some(lock) = lock {
            self.flush_project_with_lock(lock).await;
        }
    }

    /// Flushes all pending or in-flight background persistence across all projects concurrently.
    pub async fn flush_all_pending_projects(&self) {
        let locks: Vec<Arc<Mutex<ProjectPersistState>>> = {
            let map = self
                .inner
                .project_persist_locks
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.values().cloned().collect()
        };
        if locks.is_empty() {
            return;
        }
        let mut join_set = tokio::task::JoinSet::new();
        for lock in locks {
            let state = self.clone();
            join_set.spawn(async move {
                state.flush_project_with_lock(lock).await;
            });
        }
        while join_set.join_next().await.is_some() {}
    }

    pub async fn persist_project_with_lock(
        &self,
        lock: Arc<Mutex<ProjectPersistState>>,
        project: Arc<Project>,
    ) {
        let io_lock = {
            let state = lock.lock().await;
            if state.deleted {
                return;
            }
            if state
                .last_revision
                .is_some_and(|last_rev| project.revision <= last_rev)
            {
                return;
            }
            state.io_lock.clone()
        };
        let _io_guard = io_lock.lock().await;
        {
            let state = lock.lock().await;
            if state.deleted {
                return;
            }
            if state
                .last_revision
                .is_some_and(|last_rev| project.revision <= last_rev)
            {
                return;
            }
        }
        let path = self.project_file_path(&project.id);
        let project_id = project.id.clone();
        let revision = project.revision;
        let res =
            tokio::task::spawn_blocking(move || save_project_atomic(project.as_ref(), &path)).await;
        let mut state = lock.lock().await;
        match res {
            Ok(Ok(())) => {
                self.inner
                    .project_disk_flushes
                    .fetch_add(1, Ordering::Relaxed);
                if !state.deleted {
                    state.last_revision = Some(
                        state
                            .last_revision
                            .map_or(revision, |prev| prev.max(revision)),
                    );
                    if state
                        .pending
                        .as_ref()
                        .is_some_and(|p| p.revision <= revision)
                    {
                        state.pending = None;
                        state.first_dirty_at = None;
                        state.last_dirty_at = None;
                    }
                }
            }
            Ok(Err(err)) => {
                tracing::error!(project_id = %project_id, "failed to persist project: {err}");
            }
            Err(err) => {
                tracing::error!(project_id = %project_id, "project persist task failed: {err}");
            }
        }
    }

    pub async fn persist_project_locked(&self, project: Arc<Project>) {
        let lock = self.project_persist_lock(&project.id);
        self.persist_project_with_lock(lock, project).await;
    }

    /// Removes the project's persistence lock entry from the outer map, marks it deleted
    /// (canceling any pending debounced save), serializes against any in-flight save via
    /// `io_lock`, and deletes `projects/<project_id>.json` in `spawn_blocking`.
    pub async fn delete_project_file_locked(&self, project_id: &str) {
        {
            let mut sequencers = self
                .inner
                .project_event_sequencers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            sequencers.remove(project_id);
        }
        let lock = {
            let mut locks = self
                .inner
                .project_persist_locks
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            locks.remove(project_id)
        };
        let io_lock = match lock.as_ref() {
            Some(lock) => {
                let mut guard = lock.lock().await;
                guard.deleted = true;
                guard.pending = None;
                guard.first_dirty_at = None;
                guard.last_dirty_at = None;
                guard.flush_requested = false;
                guard.notify.notify_one();
                guard.flushed_tx.send_modify(|v| *v = v.wrapping_add(1));
                Some(guard.io_lock.clone())
            }
            None => None,
        };
        let _io_guard = match io_lock.as_ref() {
            Some(io_lock) => Some(io_lock.lock().await),
            None => None,
        };
        let project_file = self.project_file_path(project_id);
        let pid = project_id.to_string();
        let _ = tokio::task::spawn_blocking(move || {
            if let Err(err) = std::fs::remove_file(&project_file)
                && err.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(
                    project_id = %pid,
                    path = %project_file.display(),
                    "failed to remove project file on delete: {err}"
                );
            }
        })
        .await;
    }

    pub fn brand_file_path(&self, brand_id: &str) -> PathBuf {
        self.inner
            .workspace_dir
            .join("brands")
            .join(format!("{brand_id}.json"))
    }

    pub fn brand_disk_flushes(&self) -> u64 {
        self.inner.brand_disk_flushes.load(Ordering::Relaxed)
    }

    pub fn next_brand_revision(&self, brand_id: &str) -> u64 {
        let mut revisions = self
            .inner
            .brand_revisions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entry = revisions.entry(brand_id.to_string()).or_insert(0);
        *entry = entry.wrapping_add(1);
        *entry
    }

    pub fn brand_persist_lock(&self, brand_id: &str) -> Arc<Mutex<BrandPersistState>> {
        let mut locks = self
            .inner
            .brand_persist_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        locks
            .entry(brand_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(BrandPersistState::default())))
            .clone()
    }

    /// Records the latest dirty `Arc<BrandPlaybook>` snapshot for debounced background
    /// persistence without waiting for disk serialization or `file.sync_all()`.
    pub async fn enqueue_brand_persist(
        &self,
        lock: Arc<Mutex<BrandPersistState>>,
        brand: Arc<BrandPlaybook>,
        revision: u64,
    ) {
        let now = tokio::time::Instant::now();
        let should_spawn = {
            let mut state = lock.lock().await;
            if state
                .last_revision
                .is_some_and(|last_rev| revision <= last_rev)
            {
                return;
            }
            let is_newer_than_pending = state
                .pending
                .as_ref()
                .is_none_or(|(existing_rev, _)| revision > *existing_rev);
            if is_newer_than_pending {
                state.pending = Some((revision, brand));
                state.last_dirty_at = Some(now);
                if state.first_dirty_at.is_none() {
                    state.first_dirty_at = Some(now);
                }
            }
            state.notify.notify_one();
            if !state.worker_active {
                state.worker_active = true;
                true
            } else {
                false
            }
        };

        if should_spawn {
            let state_bg = self.clone();
            self.spawn_background_task(async move {
                state_bg.run_brand_persist_worker(lock).await;
            });
        }
    }

    async fn run_brand_persist_worker(&self, lock: Arc<Mutex<BrandPersistState>>) {
        enum WorkerAction {
            Exit,
            Sleep {
                until: tokio::time::Instant,
                notify: Arc<Notify>,
            },
            Write {
                revision: u64,
                brand: Arc<BrandPlaybook>,
                io_lock: Arc<Mutex<()>>,
            },
        }

        let shutdown = self.inner.shutdown.clone();
        loop {
            let action = {
                let mut state = lock.lock().await;
                if let Some((pending_rev, _)) = state.pending.as_ref()
                    && state
                        .last_revision
                        .is_some_and(|last_rev| *pending_rev <= last_rev)
                {
                    state.pending = None;
                    state.first_dirty_at = None;
                    state.last_dirty_at = None;
                }

                if state.pending.is_none() {
                    state.flush_requested = false;
                    state.worker_active = false;
                    state.flushed_tx.send_modify(|v| *v = v.wrapping_add(1));
                    WorkerAction::Exit
                } else {
                    let now = tokio::time::Instant::now();
                    let last_dirty = state.last_dirty_at.unwrap_or(now);
                    let first_dirty = state.first_dirty_at.unwrap_or(now);
                    let target_deadline = (last_dirty + self.inner.persist_debounce)
                        .min(first_dirty + self.inner.persist_max_wait);

                    if state.flush_requested || shutdown.is_cancelled() || now >= target_deadline {
                        let (revision, brand) = state.pending.take().expect("checked pending Some");
                        state.first_dirty_at = None;
                        state.last_dirty_at = None;
                        state.in_flight_write = true;
                        let io_lock = state.io_lock.clone();
                        WorkerAction::Write {
                            revision,
                            brand,
                            io_lock,
                        }
                    } else {
                        WorkerAction::Sleep {
                            until: target_deadline,
                            notify: state.notify.clone(),
                        }
                    }
                }
            };

            match action {
                WorkerAction::Exit => return,
                WorkerAction::Sleep { until, notify } => {
                    tokio::select! {
                        _ = tokio::time::sleep_until(until) => {}
                        _ = notify.notified() => {}
                        _ = shutdown.cancelled() => {}
                    }
                }
                WorkerAction::Write {
                    revision,
                    brand,
                    io_lock,
                } => {
                    let _io_guard = io_lock.lock().await;
                    let should_write = {
                        let state = lock.lock().await;
                        !state
                            .last_revision
                            .is_some_and(|last_rev| revision <= last_rev)
                    };

                    if should_write {
                        let path = self.brand_file_path(&brand.id);
                        let brand_id = brand.id.clone();
                        let res = tokio::task::spawn_blocking(move || {
                            save_json_atomic(brand.as_ref(), &path)
                        })
                        .await;
                        let mut state = lock.lock().await;
                        state.in_flight_write = false;
                        match res {
                            Ok(Ok(())) => {
                                self.inner
                                    .brand_disk_flushes
                                    .fetch_add(1, Ordering::Relaxed);
                                state.last_revision = Some(
                                    state
                                        .last_revision
                                        .map_or(revision, |prev| prev.max(revision)),
                                );
                                if state
                                    .pending
                                    .as_ref()
                                    .is_some_and(|(p_rev, _)| *p_rev <= revision)
                                {
                                    state.pending = None;
                                    state.first_dirty_at = None;
                                    state.last_dirty_at = None;
                                }
                            }
                            Ok(Err(err)) => {
                                tracing::error!(
                                    brand_id = %brand_id,
                                    "failed to persist brand in background: {err}"
                                );
                            }
                            Err(err) => {
                                tracing::error!(
                                    brand_id = %brand_id,
                                    "background brand persist task failed: {err}"
                                );
                            }
                        }
                        if state.pending.is_none() {
                            state.flush_requested = false;
                            state.flushed_tx.send_modify(|v| *v = v.wrapping_add(1));
                        }
                    } else {
                        let mut state = lock.lock().await;
                        state.in_flight_write = false;
                        if state.pending.is_none() {
                            state.flush_requested = false;
                            state.flushed_tx.send_modify(|v| *v = v.wrapping_add(1));
                        }
                    }
                }
            }
        }
    }

    async fn flush_brand_with_lock(&self, lock: Arc<Mutex<BrandPersistState>>) {
        loop {
            let (mut rx, should_spawn) = {
                let mut state = lock.lock().await;
                if state.pending.is_none() && !state.in_flight_write {
                    return;
                }
                state.flush_requested = true;
                let should_spawn = if !state.worker_active && state.pending.is_some() {
                    state.worker_active = true;
                    true
                } else {
                    false
                };
                state.notify.notify_one();
                (state.flushed_tx.subscribe(), should_spawn)
            };
            if should_spawn {
                let state_bg = self.clone();
                let lock_bg = lock.clone();
                self.spawn_background_task(async move {
                    state_bg.run_brand_persist_worker(lock_bg).await;
                });
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
    }

    /// Flushes any pending or in-flight background persistence for a single brand.
    pub async fn flush_brand(&self, brand_id: &str) {
        let lock = {
            let locks = self
                .inner
                .brand_persist_locks
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            locks.get(brand_id).cloned()
        };
        if let Some(lock) = lock {
            self.flush_brand_with_lock(lock).await;
        }
    }

    /// Flushes all pending or in-flight background persistence across all brands concurrently.
    pub async fn flush_all_pending_brands(&self) {
        let locks: Vec<Arc<Mutex<BrandPersistState>>> = {
            let map = self
                .inner
                .brand_persist_locks
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.values().cloned().collect()
        };
        if locks.is_empty() {
            return;
        }
        let mut join_set = tokio::task::JoinSet::new();
        for lock in locks {
            let state = self.clone();
            join_set.spawn(async move {
                state.flush_brand_with_lock(lock).await;
            });
        }
        while join_set.join_next().await.is_some() {}
    }

    pub async fn persist_brand_with_lock(
        &self,
        lock: Arc<Mutex<BrandPersistState>>,
        brand: Arc<BrandPlaybook>,
        revision: u64,
    ) -> Result<(), String> {
        let io_lock = {
            let state = lock.lock().await;
            if state
                .last_revision
                .is_some_and(|last_rev| revision <= last_rev)
            {
                return Ok(());
            }
            state.io_lock.clone()
        };
        let _io_guard = io_lock.lock().await;
        {
            let state = lock.lock().await;
            if state
                .last_revision
                .is_some_and(|last_rev| revision <= last_rev)
            {
                return Ok(());
            }
        }
        let path = self.brand_file_path(&brand.id);
        let brand_id = brand.id.clone();
        let res =
            tokio::task::spawn_blocking(move || save_json_atomic(brand.as_ref(), &path)).await;
        let mut state = lock.lock().await;
        match res {
            Ok(Ok(())) => {
                self.inner
                    .brand_disk_flushes
                    .fetch_add(1, Ordering::Relaxed);
                state.last_revision = Some(
                    state
                        .last_revision
                        .map_or(revision, |prev| prev.max(revision)),
                );
                if state
                    .pending
                    .as_ref()
                    .is_some_and(|(p_rev, _)| *p_rev <= revision)
                {
                    state.pending = None;
                    state.first_dirty_at = None;
                    state.last_dirty_at = None;
                    state.notify.notify_one();
                }
                Ok(())
            }
            Ok(Err(err)) => {
                tracing::error!(brand_id = %brand_id, "failed to persist brand: {err}");
                Err(err)
            }
            Err(err) => {
                let msg = format!("brand persist task failed: {err}");
                tracing::error!(brand_id = %brand_id, "{msg}");
                Err(msg)
            }
        }
    }

    fn project_event_sequencer(
        &self,
        project_id: &str,
    ) -> Arc<std::sync::Mutex<ProjectEventSequencer>> {
        let mut sequencers = self
            .inner
            .project_event_sequencers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        sequencers
            .entry(project_id.to_string())
            .or_insert_with(|| Arc::new(std::sync::Mutex::new(ProjectEventSequencer::default())))
            .clone()
    }

    /// Reserves an ordered broadcast slot and monotonic commit timestamp for
    /// `project_id` while `projects.write().await` is held so JSON serialization
    /// can run after dropping the global write lock.
    pub fn reserve_project_emit(&self, project_id: &str) -> ProjectEmitTicket {
        let sequencer = self.project_event_sequencer(project_id);
        let (seq, timestamp) = {
            let mut guard = sequencer.lock().unwrap_or_else(|e| e.into_inner());
            let seq = guard.next_ticket;
            guard.next_ticket = guard.next_ticket.wrapping_add(1);
            let now = Utc::now();
            let timestamp = guard.last_timestamp.map_or(now, |prev| prev.max(now));
            guard.last_timestamp = Some(timestamp);
            (seq, timestamp)
        };
        ProjectEmitTicket {
            state: self.clone(),
            sequencer,
            seq,
            timestamp,
            completed: false,
        }
    }

    async fn finish_project_mutation(
        &self,
        persist_mode: ProjectPersistMode,
        event: EngineEvent,
        emit_ticket: ProjectEmitTicket,
        persist: Option<(Arc<Mutex<ProjectPersistState>>, Arc<Project>)>,
    ) {
        emit_ticket.emit(event);
        if let Some((persist_lock, project)) = persist {
            match persist_mode {
                ProjectPersistMode::None => {}
                ProjectPersistMode::Debounced => {
                    self.enqueue_project_persist(persist_lock, project).await;
                }
                ProjectPersistMode::Immediate => {
                    self.persist_project_with_lock(persist_lock, project).await;
                }
            }
        }
    }

    /// Runs a single-event project mutation under `projects.write().await`, reserves
    /// an ordered emit ticket (and persistence lock when `persist_mode != None`),
    /// drops the write lock, broadcasts the event, and persists according to `persist_mode`.
    pub(crate) async fn mutate_project<T, F>(
        &self,
        project_id: &str,
        persist_mode: ProjectPersistMode,
        mutate: F,
    ) -> Result<T, ProjectMutationError>
    where
        F: FnOnce(&mut ProjectEngine) -> Result<(T, EngineEvent), solaris_core_ir::CoreError>,
    {
        let (value, event, emit_ticket, persist) = {
            let mut guard = self.inner.projects.write().await;
            let engine = guard
                .get_mut(project_id)
                .ok_or_else(|| ProjectMutationError::NotFound(project_id.to_string()))?;
            let (value, event) = mutate(engine).map_err(ProjectMutationError::Core)?;
            let persist = match persist_mode {
                ProjectPersistMode::None => None,
                ProjectPersistMode::Debounced | ProjectPersistMode::Immediate => {
                    Some((self.project_persist_lock(project_id), engine.project_arc()))
                }
            };
            let emit_ticket = self.reserve_project_emit(project_id);
            (value, event, emit_ticket, persist)
        };
        self.finish_project_mutation(persist_mode, event, emit_ticket, persist)
            .await;
        Ok(value)
    }

    /// Best-effort single-event project mutation for background writebacks.
    /// Returns `false` without emitting or persisting if the project is missing
    /// or `mutate` returns `None`.
    pub(crate) async fn try_mutate_project<F>(
        &self,
        project_id: &str,
        persist_mode: ProjectPersistMode,
        mutate: F,
    ) -> bool
    where
        F: FnOnce(&mut ProjectEngine) -> Option<EngineEvent>,
    {
        let pending = {
            let mut guard = self.inner.projects.write().await;
            if let Some(engine) = guard.get_mut(project_id)
                && let Some(event) = mutate(engine)
            {
                let persist = match persist_mode {
                    ProjectPersistMode::None => None,
                    ProjectPersistMode::Debounced | ProjectPersistMode::Immediate => {
                        Some((self.project_persist_lock(project_id), engine.project_arc()))
                    }
                };
                let emit_ticket = self.reserve_project_emit(project_id);
                Some((event, emit_ticket, persist))
            } else {
                None
            }
        };
        let Some((event, emit_ticket, persist)) = pending else {
            return false;
        };
        self.finish_project_mutation(persist_mode, event, emit_ticket, persist)
            .await;
        true
    }

    pub fn emit(&self, event: EngineEvent) {
        if self.inner.events_tx.receiver_count() == 0 {
            return;
        }
        let envelope = EngineEventEnvelope::now(event);
        match BroadcastEvent::from_envelope(&envelope) {
            Ok(broadcast_event) => {
                self.inner
                    .ws_json_serializations
                    .fetch_add(1, Ordering::Relaxed);
                let _ = self.inner.events_tx.send(Arc::new(broadcast_event));
            }
            Err(err) => {
                tracing::error!("failed to serialize engine event for broadcast: {err}");
            }
        }
    }

    pub fn ws_json_serializations(&self) -> u64 {
        self.inner.ws_json_serializations.load(Ordering::Relaxed)
    }

    pub fn emit_assets_changed(&self, action: &str, asset_id: Option<&str>) {
        self.emit(EngineEvent::AssetsChanged {
            action: action.to_string(),
            asset_id: asset_id.map(str::to_string),
        });
    }

    fn assets_dir(&self) -> PathBuf {
        self.inner.workspace_dir.join("assets")
    }

    pub fn dismissed_starters_writes(&self) -> u64 {
        self.inner.dismissed_starters_writes.load(Ordering::Relaxed)
    }

    pub fn last_bulk_asset_persist_lock_hold_ns(&self) -> u64 {
        self.inner
            .last_bulk_asset_persist_lock_hold_ns
            .load(Ordering::Relaxed)
    }

    pub fn record_bulk_asset_persist_lock_hold(&self, elapsed: std::time::Duration) {
        self.inner
            .last_bulk_asset_persist_lock_hold_ns
            .store(elapsed.as_nanos() as u64, Ordering::Relaxed);
    }

    async fn persist_dismissed_starters(&self) -> Result<(), String> {
        let mut ids: Vec<String> = self
            .inner
            .dismissed_starters
            .read()
            .await
            .iter()
            .cloned()
            .collect();
        ids.sort();
        save_json_atomic_async(ids, self.assets_dir().join(DISMISSED_STARTERS_FILE)).await?;
        self.inner
            .dismissed_starters_writes
            .fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Must be called while holding `asset_persist_lock`. Re-saving a dismissed
    /// starter (e.g. via import or the AI) un-dismisses it.
    pub async fn undismiss_starter_locked(&self, asset_id: &str) -> Result<(), String> {
        let removed = self.inner.dismissed_starters.write().await.remove(asset_id);
        if removed {
            self.persist_dismissed_starters().await?;
        }
        Ok(())
    }

    /// Must be called while holding `asset_persist_lock`. Re-saving dismissed
    /// starters in a batch un-dismisses all matching IDs with at most one disk write.
    pub async fn undismiss_starters_batch_locked(
        &self,
        asset_ids: &[String],
    ) -> Result<(), String> {
        let removed_any = {
            let mut dismissed = self.inner.dismissed_starters.write().await;
            let mut any = false;
            for id in asset_ids {
                if dismissed.remove(id.as_str()) {
                    any = true;
                }
            }
            any
        };
        if removed_any {
            self.persist_dismissed_starters().await?;
        }
        Ok(())
    }

    /// Deletes a saved GFX asset from disk + memory. Existing timeline clips keep
    /// their `inline_html` copy so playback/export never breaks.
    pub async fn delete_asset(&self, asset_id: &str) -> Result<(), (StatusCode, String)> {
        validate_safe_id(asset_id)?;
        let _persist = self.inner.asset_persist_lock.lock().await;
        if !self.inner.assets.read().await.contains_key(asset_id) {
            return Err((
                StatusCode::NOT_FOUND,
                format!("GFX asset '{asset_id}' not found"),
            ));
        }
        let is_starter = starter_code_assets().iter().any(|s| s.id == asset_id);
        let newly_dismissed = if is_starter {
            let mut candidate: Vec<String> = self
                .inner
                .dismissed_starters
                .read()
                .await
                .iter()
                .cloned()
                .collect();
            let inserted = !candidate.iter().any(|id| id == asset_id);
            if inserted {
                candidate.push(asset_id.to_string());
            }
            candidate.sort();
            save_json_atomic_async(candidate, self.assets_dir().join(DISMISSED_STARTERS_FILE))
                .await
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
            if inserted {
                self.inner
                    .dismissed_starters
                    .write()
                    .await
                    .insert(asset_id.to_string());
            }
            inserted
        } else {
            false
        };

        let path = self.assets_dir().join(format!("{asset_id}.json"));
        let remove_res = tokio::task::spawn_blocking(move || match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|inner| inner);
        if let Err(err) = remove_res {
            if newly_dismissed {
                self.inner.dismissed_starters.write().await.remove(asset_id);
                let _ = self.persist_dismissed_starters().await;
            }
            return Err((StatusCode::INTERNAL_SERVER_ERROR, err));
        }

        self.inner.assets.write().await.remove(asset_id);
        drop(_persist);
        self.emit_assets_changed("deleted", Some(asset_id));
        Ok(())
    }

    /// Clears dismissed starters and re-seeds every missing built-in GFX.
    pub async fn restore_starter_assets(
        &self,
    ) -> Result<(usize, Vec<SavedCodeAsset>), (StatusCode, String)> {
        let candidate_missing: Vec<SavedCodeAsset> = {
            let guard = self.inner.assets.read().await;
            starter_code_assets()
                .into_iter()
                .filter(|s| !guard.contains_key(&s.id))
                .collect()
        };

        let assets_dir = self.assets_dir();
        let stage_items: Vec<(SavedCodeAsset, PathBuf)> = candidate_missing
            .iter()
            .map(|starter| {
                (
                    starter.clone(),
                    assets_dir.join(format!("{}.json", starter.id)),
                )
            })
            .collect();
        let staged = stage_json_files_batch(stage_items, ASSET_STAGE_MAX_CONCURRENCY)
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;

        let _persist = self.inner.asset_persist_lock.lock().await;
        let lock_acquired_at = std::time::Instant::now();
        let (to_commit_assets, to_commit_files, to_discard_files) = {
            let guard = self.inner.assets.read().await;
            let mut commit_assets = Vec::with_capacity(candidate_missing.len());
            let mut commit_files = Vec::with_capacity(candidate_missing.len());
            let mut discard_files = Vec::new();
            for (starter, staged_file) in candidate_missing.into_iter().zip(staged) {
                if !guard.contains_key(&starter.id) {
                    commit_assets.push(starter);
                    commit_files.push(staged_file);
                } else {
                    discard_files.push(staged_file);
                }
            }
            (commit_assets, commit_files, discard_files)
        };

        if !to_commit_files.is_empty() || !to_discard_files.is_empty() {
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                for skipped in to_discard_files {
                    skipped.discard();
                }
                let mut iter = to_commit_files.into_iter();
                while let Some(file) = iter.next() {
                    if let Err(err) = file.commit() {
                        for remaining in iter {
                            remaining.discard();
                        }
                        return Err(err);
                    }
                }
                Ok(())
            })
            .await
            .map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("starter commit task error: {e}"),
                )
            })?
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        }

        self.inner.dismissed_starters.write().await.clear();
        self.persist_dismissed_starters()
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        let list = {
            let mut guard = self.inner.assets.write().await;
            for starter in &to_commit_assets {
                guard.insert(starter.id.clone(), starter.clone());
            }
            let mut list: Vec<SavedCodeAsset> = guard.values().cloned().collect();
            list.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
            list
        };
        self.record_bulk_asset_persist_lock_hold(lock_acquired_at.elapsed());
        drop(_persist);
        self.emit_assets_changed("restored", None);
        Ok((to_commit_assets.len(), list))
    }

    pub fn push_log(&self, mut entry: LogEntry) {
        if entry.id.trim().is_empty() {
            entry.id = Uuid::new_v4().to_string();
        }
        entry.message = sanitize_log_text(&entry.message, 2000);
        entry.details = entry
            .details
            .take()
            .map(|d| sanitize_log_text(&d, MAX_LOG_DETAILS_CHARS))
            .filter(|d| !d.trim().is_empty());

        match entry.level {
            LogLevel::Error => {
                tracing::error!(
                    source = %entry.source,
                    project_id = ?entry.project_id,
                    agent_id = ?entry.agent_id,
                    "{}",
                    entry.message
                );
            }
            LogLevel::Warn => {
                tracing::warn!(
                    source = %entry.source,
                    project_id = ?entry.project_id,
                    agent_id = ?entry.agent_id,
                    "{}",
                    entry.message
                );
            }
            LogLevel::Info => {
                tracing::info!(
                    source = %entry.source,
                    project_id = ?entry.project_id,
                    agent_id = ?entry.agent_id,
                    "{}",
                    entry.message
                );
            }
            LogLevel::Debug => {
                tracing::debug!(
                    source = %entry.source,
                    project_id = ?entry.project_id,
                    agent_id = ?entry.agent_id,
                    "{}",
                    entry.message
                );
            }
        }

        {
            let mut guard = self.inner.logs.write().unwrap_or_else(|e| e.into_inner());
            while guard.len() >= MAX_LOG_ENTRIES {
                guard.pop_front();
            }
            guard.push_back(entry.clone());
        }
        self.emit(EngineEvent::LogEmitted {
            project_id: entry.project_id.clone(),
            entry,
        });
    }

    pub fn list_logs(
        &self,
        project_id: Option<&str>,
        min_level: Option<LogLevel>,
        limit: usize,
    ) -> Vec<LogEntry> {
        if limit == 0 {
            return Vec::new();
        }
        let cap = limit.min(MAX_LOG_ENTRIES);
        let guard = self.inner.logs.read().unwrap_or_else(|e| e.into_inner());
        let min_rank = min_level.map(log_level_rank).unwrap_or(0);
        let mut items: Vec<LogEntry> = guard
            .iter()
            .rev()
            .filter(|entry| {
                let proj_ok = match project_id {
                    Some(pid) => entry.project_id.as_deref().is_none_or(|ep| ep == pid),
                    None => true,
                };
                proj_ok && log_level_rank(entry.level) >= min_rank
            })
            .take(cap)
            .cloned()
            .collect();
        items.reverse();
        items
    }

    pub fn clear_logs(&self, project_id: Option<&str>) {
        let mut guard = self.inner.logs.write().unwrap_or_else(|e| e.into_inner());
        match project_id {
            Some(pid) => guard.retain(|e| e.project_id.as_deref() != Some(pid)),
            None => guard.clear(),
        }
    }

    pub async fn validate_timeline_command(
        &self,
        cmd: &TimelineCommand,
    ) -> Result<(), (StatusCode, String)> {
        let mut paths = Vec::new();
        if let TimelineCommand::Batch { commands, .. } = cmd {
            if commands.is_empty() {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "batch command must contain at least one sub-command".to_string(),
                ));
            }
            if commands.len() > MAX_BATCH_COMMANDS {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("batch command exceeds maximum of {MAX_BATCH_COMMANDS} sub-commands"),
                ));
            }
            for sub in commands {
                if matches!(sub, TimelineCommand::Batch { .. }) {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        "nested batch commands are not allowed".to_string(),
                    ));
                }
                collect_timeline_command_validation(sub, &mut paths)?;
            }
        } else {
            collect_timeline_command_validation(cmd, &mut paths)?;
        }
        self.validate_readable_paths_async(paths)
            .await
            .map_err(map_storage_error)
    }

    pub async fn load_brand_metadata(
        &self,
        brand_playbook_id: &str,
    ) -> (BrandTokens, Option<String>) {
        let guard = self.inner.brands.read().await;
        if let Some(brand) = guard.get(brand_playbook_id) {
            (brand.tokens.clone(), brand.default_lut.clone())
        } else {
            (default_brand_tokens(), None)
        }
    }

    pub async fn invalidate_brand_font_cache(&self, brand_id: &str) {
        self.inner
            .brand_font_cache
            .write()
            .await
            .invalidate(brand_id);
    }

    pub fn brand_font_disk_loads(&self) -> u64 {
        self.inner.brand_font_disk_loads.load(Ordering::Relaxed)
    }

    pub async fn invalidate_brand_lut_cache(&self, brand_id: &str) {
        self.inner
            .brand_lut_cache
            .write()
            .await
            .invalidate(brand_id);
    }

    pub fn brand_lut_disk_loads(&self) -> u64 {
        self.inner.brand_lut_disk_loads.load(Ordering::Relaxed)
    }

    pub async fn load_brand_lut_cached(
        &self,
        brand_id: &str,
        lut_path: &str,
    ) -> Result<(Bytes, String), (StatusCode, String)> {
        let (cached_entry, captured_generation) = {
            let guard = self.inner.brand_lut_cache.read().await;
            let entry = guard.peek(brand_id).filter(|e| e.lut_path == lut_path);
            (entry, guard.generation())
        };

        if let Some(entry) = cached_entry {
            let resolved_path = entry.resolved_path.clone();
            let expected_len = entry.len;
            let expected_mod = entry.modified;
            let is_valid = tokio::task::spawn_blocking(move || {
                fs::metadata(&resolved_path).ok().is_some_and(|meta| {
                    meta.is_file()
                        && meta.len() == expected_len
                        && meta.modified().ok() == expected_mod
                })
            })
            .await
            .unwrap_or(false);

            if is_valid {
                self.inner.brand_lut_cache.write().await.touch(brand_id);
                return Ok((entry.json_bytes.clone(), entry.etag.clone()));
            }
        }

        let safe_path = self
            .resolve_readable_path_async(lut_path.to_string())
            .await
            .map_err(map_storage_error)?;

        let path_for_blocking = safe_path.clone();
        let (json_bytes, etag, file_len, file_modified) =
            tokio::task::spawn_blocking(move || -> Result<_, (StatusCode, String)> {
                let meta = fs::metadata(&path_for_blocking)
                    .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
                let parsed = parse_cube_file(&path_for_blocking)
                    .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
                let json_vec = serde_json::to_vec(&parsed)
                    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
                let hash = digest::digest(&digest::SHA256, &json_vec);
                let mut etag = String::with_capacity(66);
                etag.push('"');
                for b in hash.as_ref() {
                    use std::fmt::Write as _;
                    let _ = write!(&mut etag, "{b:02x}");
                }
                etag.push('"');
                Ok((
                    Bytes::from(json_vec),
                    etag,
                    meta.len(),
                    meta.modified().ok(),
                ))
            })
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;

        self.inner
            .brand_lut_disk_loads
            .fetch_add(1, Ordering::Relaxed);

        let approx_bytes = json_bytes.len()
            + etag.len()
            + brand_id.len()
            + lut_path.len()
            + safe_path.as_os_str().len();
        self.inner.brand_lut_cache.write().await.insert(
            CachedBrandLut {
                brand_id: brand_id.to_string(),
                lut_path: lut_path.to_string(),
                resolved_path: safe_path,
                len: file_len,
                modified: file_modified,
                json_bytes: json_bytes.clone(),
                etag: etag.clone(),
                approx_bytes,
            },
            captured_generation,
        );

        Ok((json_bytes, etag))
    }

    pub fn whisper_model_discovery_scans(&self) -> u64 {
        self.inner
            .whisper_model_discovery_scans
            .load(Ordering::Relaxed)
    }

    pub fn media_canonicalize_calls(&self) -> u64 {
        self.inner.media_canonicalize_calls.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn set_whisper_model_cache_ttl_for_test(&self, ttl: std::time::Duration) {
        self.inner.whisper_model_cache_ttl_ms.store(
            ttl.as_millis().min(u64::MAX as u128) as u64,
            Ordering::Relaxed,
        );
    }

    pub async fn discover_whisper_model_cached(&self, force_refresh: bool) -> Option<PathBuf> {
        let ttl = std::time::Duration::from_millis(
            self.inner
                .whisper_model_cache_ttl_ms
                .load(Ordering::Relaxed),
        );

        if !force_refresh {
            let guard = self.inner.whisper_model_cache.read().await;
            if let Some(cached) = guard.as_ref()
                && cached.checked_at.elapsed() < ttl
            {
                return cached.path.clone();
            }
        }

        let _refresh_guard = self.inner.whisper_model_refresh_lock.lock().await;

        if !force_refresh {
            let guard = self.inner.whisper_model_cache.read().await;
            if let Some(cached) = guard.as_ref()
                && cached.checked_at.elapsed() < ttl
            {
                return cached.path.clone();
            }
        }

        let workspace_dir = self.inner.workspace_dir.clone();
        match tokio::task::spawn_blocking(move || {
            solaris_media_engine::discover_whisper_model(Some(&workspace_dir))
        })
        .await
        {
            Ok(path) => {
                self.inner
                    .whisper_model_discovery_scans
                    .fetch_add(1, Ordering::Relaxed);
                let mut guard = self.inner.whisper_model_cache.write().await;
                *guard = Some(CachedWhisperModel {
                    path: path.clone(),
                    checked_at: std::time::Instant::now(),
                });
                path
            }
            Err(err) => {
                tracing::warn!("whisper model discovery task failed: {err}");
                None
            }
        }
    }

    pub async fn load_brand_fonts_cached(&self, brand_playbook_id: &str) -> Vec<BrandFontData> {
        let brand_font_refs: Vec<(String, String)> = {
            let guard = self.inner.brands.read().await;
            match guard.get(brand_playbook_id) {
                Some(brand) => brand
                    .reference_media
                    .iter()
                    .filter(|r| r.kind == BrandReferenceKind::Font)
                    .map(|r| (r.name.clone(), r.path.clone()))
                    .collect(),
                None => Vec::new(),
            }
        };

        if brand_font_refs.is_empty() {
            return Vec::new();
        }

        // Fast path: check cached entry and validate cached file length & mtime without reading bytes.
        let (cached_entry, captured_generation) = {
            let guard = self.inner.brand_font_cache.read().await;
            let entry = guard
                .peek(brand_playbook_id)
                .filter(|e| e.font_refs == brand_font_refs);
            (entry, guard.generation())
        };

        if let Some(entry) = cached_entry {
            let is_valid = if entry.files.is_empty() {
                true
            } else {
                let checks: Vec<(PathBuf, u64, Option<SystemTime>)> = entry
                    .files
                    .iter()
                    .map(|f| (f.resolved_path.clone(), f.len, f.modified))
                    .collect();
                tokio::task::spawn_blocking(move || {
                    checks
                        .into_iter()
                        .all(|(path, expected_len, expected_mod)| {
                            fs::metadata(&path).ok().is_some_and(|meta| {
                                meta.is_file()
                                    && meta.len() == expected_len
                                    && meta.modified().ok() == expected_mod
                            })
                        })
                })
                .await
                .unwrap_or(false)
            };

            if is_valid {
                self.inner
                    .brand_font_cache
                    .write()
                    .await
                    .touch(brand_playbook_id);
                return entry.files.iter().map(|f| f.data.clone()).collect();
            }
        }

        // Cache miss: enforce workspace confinement on every path, then read & base64-encode off the async runtime.
        let resolved_paths = self
            .resolve_readable_paths_concurrent(
                brand_font_refs
                    .iter()
                    .map(|(_, raw_font_path)| raw_font_path.as_str()),
                DEFAULT_BATCH_RESOLVE_CONCURRENCY,
            )
            .await;
        let mut resolved_refs: Vec<(String, PathBuf)> = Vec::with_capacity(brand_font_refs.len());
        for (font_name, raw_font_path) in &brand_font_refs {
            if let Some(Ok(resolved_font)) = resolved_paths.get(raw_font_path) {
                resolved_refs.push((font_name.clone(), resolved_font.clone()));
            }
        }

        let (loaded_files, disk_reads) = tokio::task::spawn_blocking(move || {
            let mut files: Vec<CachedBrandFontFile> = Vec::with_capacity(resolved_refs.len());
            let mut reads: u64 = 0;
            for (font_name, resolved_font) in resolved_refs {
                if let Ok(meta) = fs::metadata(&resolved_font)
                    && meta.is_file()
                    && meta.len() <= MAX_BRAND_FONT_BYTES
                    && let Ok(bytes) = fs::read(&resolved_font)
                    && (bytes.len() as u64) <= MAX_BRAND_FONT_BYTES
                {
                    reads += 1;
                    let ext = resolved_font
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let mime = match ext.as_str() {
                        "woff2" => "font/woff2",
                        "woff" => "font/woff",
                        "otf" => "font/otf",
                        _ => "font/ttf",
                    };
                    let stem = Path::new(&font_name)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or(&font_name)
                        .to_string();
                    let data = BrandFontData {
                        family: stem,
                        mime: mime.to_string(),
                        data_base64: BASE64_STANDARD.encode(&bytes),
                    };
                    files.push(CachedBrandFontFile {
                        resolved_path: resolved_font,
                        len: meta.len(),
                        modified: meta.modified().ok(),
                        data,
                    });
                }
            }
            (files, reads)
        })
        .await
        .unwrap_or_default();

        if disk_reads > 0 {
            self.inner
                .brand_font_disk_loads
                .fetch_add(disk_reads, Ordering::Relaxed);
        }

        let out: Vec<BrandFontData> = loaded_files.iter().map(|f| f.data.clone()).collect();
        let approx_bytes: usize = loaded_files
            .iter()
            .map(|f| f.data.family.len() + f.data.mime.len() + f.data.data_base64.len())
            .sum();

        self.inner.brand_font_cache.write().await.insert(
            CachedBrandFonts {
                brand_id: brand_playbook_id.to_string(),
                font_refs: brand_font_refs,
                files: loaded_files,
                approx_bytes,
            },
            captured_generation,
        );

        out
    }

    pub async fn load_brand_render_context(
        &self,
        brand_playbook_id: &str,
    ) -> (BrandTokens, Option<String>, Vec<BrandFontData>) {
        let (brand_tokens, brand_default_lut) = self.load_brand_metadata(brand_playbook_id).await;
        let brand_fonts = self.load_brand_fonts_cached(brand_playbook_id).await;
        (brand_tokens, brand_default_lut, brand_fonts)
    }

    pub async fn register_gfx_sandbox(&self, html: String) -> Result<String, (StatusCode, String)> {
        if html.len() > MAX_GFX_SANDBOX_BYTES {
            return Err((
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("GFX sandbox HTML exceeds maximum size of {MAX_GFX_SANDBOX_BYTES} bytes"),
            ));
        }
        let hash = digest::digest(&digest::SHA256, html.as_bytes());
        let mut id = String::with_capacity(32);
        for b in &hash.as_ref()[..16] {
            use std::fmt::Write as _;
            let _ = write!(&mut id, "{b:02x}");
        }

        let mut guard = self.inner.gfx_sandboxes.write().await;
        if let Some(pos) = guard.iter().position(|(k, _)| k == &id) {
            if let Some(entry) = guard.remove(pos) {
                guard.push_back(entry);
            }
        } else {
            let mut total_bytes: usize = guard.iter().map(|(_, h)| h.len()).sum();
            let incoming_bytes = html.len();
            while guard.len() >= MAX_GFX_SANDBOXES
                || (!guard.is_empty()
                    && total_bytes.saturating_add(incoming_bytes) > MAX_GFX_SANDBOX_TOTAL_BYTES)
            {
                if let Some((_, evicted)) = guard.pop_front() {
                    total_bytes = total_bytes.saturating_sub(evicted.len());
                } else {
                    break;
                }
            }
            guard.push_back((id.clone(), html));
        }
        Ok(id)
    }

    pub async fn get_gfx_sandbox(&self, sandbox_id: &str) -> Option<String> {
        let guard = self.inner.gfx_sandboxes.read().await;
        guard
            .iter()
            .rev()
            .find(|(k, _)| k == sandbox_id)
            .map(|(_, html)| html.clone())
    }

    pub async fn issue_gfx_sandbox_token(
        &self,
        sandbox_id: &str,
        session_id: Option<String>,
    ) -> (String, u64) {
        let now = Utc::now();
        let token = generate_opaque_token();
        let digest = token_digest(&token);
        let session_id_digest = session_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(token_digest);
        let expires_at = now + Duration::seconds(GFX_SANDBOX_TOKEN_TTL_SECS as i64);
        let mut guard = self.inner.gfx_sandbox_tokens.write().await;
        guard.retain(|_, entry| entry.expires_at > now);
        while guard.len() >= MAX_GFX_SANDBOX_TOKENS {
            if let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, entry)| entry.expires_at)
                .map(|(k, _)| *k)
            {
                guard.remove(&oldest);
            } else {
                break;
            }
        }
        guard.insert(
            digest,
            GfxSandboxTokenEntry {
                sandbox_id: sandbox_id.to_string(),
                expires_at,
                session_id_digest,
            },
        );
        (token, GFX_SANDBOX_TOKEN_TTL_SECS)
    }

    pub async fn verify_gfx_sandbox_token(&self, sandbox_id: &str, candidate: &str) -> bool {
        if sandbox_id.is_empty() || candidate.is_empty() {
            return false;
        }
        let digest = token_digest(candidate);
        let now = Utc::now();
        let guard = self.inner.gfx_sandbox_tokens.read().await;
        guard
            .get(&digest)
            .is_some_and(|entry| entry.expires_at > now && entry.sandbox_id == sandbox_id)
    }

    pub async fn issue_media_ticket(&self, session_id: Option<String>) -> String {
        let now = Utc::now();
        let token = generate_opaque_token();
        let digest = token_digest(&token);
        let session_id_digest = session_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(token_digest);
        let expires_at = now + Duration::minutes(30);
        let mut guard = self.inner.media_tickets.write().await;
        guard.retain(|_, entry| entry.expires_at > now);
        while guard.len() >= MAX_EPHEMERAL_TOKENS {
            if let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, entry)| entry.expires_at)
                .map(|(k, _)| *k)
            {
                guard.remove(&oldest);
            } else {
                break;
            }
        }
        guard.insert(
            digest,
            MediaTicketEntry {
                expires_at,
                session_id_digest,
            },
        );
        token
    }

    pub async fn verify_media_ticket(&self, candidate: &str) -> bool {
        if candidate.is_empty() {
            return false;
        }
        let digest = token_digest(candidate);
        let now = Utc::now();
        let guard = self.inner.media_tickets.read().await;
        guard
            .get(&digest)
            .is_some_and(|entry| entry.expires_at > now)
    }

    pub async fn issue_session_id(&self) -> String {
        issue_bounded_token(&self.inner.sessions, Duration::minutes(30)).await
    }

    pub async fn verify_session_id(&self, candidate: &str) -> bool {
        verify_bounded_token(&self.inner.sessions, candidate).await
    }

    /// Atomically persists agent credential updates to disk and applies them to the
    /// in-memory `OpenRouterClient` while holding `credentials_persist_lock`.
    pub async fn update_agent_credentials(
        &self,
        update_api_key: Option<Option<String>>,
        update_default_model: Option<Option<String>>,
    ) -> Result<(), (StatusCode, String)> {
        if update_api_key.is_none() && update_default_model.is_none() {
            return Ok(());
        }
        let _guard = self.inner.credentials_persist_lock.lock().await;
        self.write_agent_credentials_locked(update_api_key.clone(), update_default_model.clone())
            .await?;
        if let Some(next_key) = update_api_key {
            let is_setting = next_key.is_some();
            self.inner.openrouter.set_api_key(next_key);
            if is_setting {
                self.inner.model_advisor.clear_error_cooldown().await;
            }
        }
        if let Some(next_model) = update_default_model {
            self.inner.openrouter.set_default_model(next_model);
        }
        Ok(())
    }

    async fn write_agent_credentials_locked(
        &self,
        update_api_key: Option<Option<String>>,
        update_default_model: Option<Option<String>>,
    ) -> Result<(), (StatusCode, String)> {
        let workspace_dir = self.inner.workspace_dir.clone();
        tokio::task::spawn_blocking(move || {
            let mut creds = load_persisted_credentials(&workspace_dir);
            if let Some(next_key) = update_api_key {
                creds.openrouter_api_key = next_key;
            }
            if let Some(next_model) = update_default_model {
                creds.default_model = next_model;
            }
            save_persisted_credentials_atomic(&workspace_dir, &creds)
        })
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("credentials persist task failed: {e}"),
            )
        })?
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to persist local agent credentials: {e}"),
            )
        })
    }

    pub async fn revoke_session_id(&self, candidate: &str) {
        if candidate.is_empty() {
            return;
        }
        let digest = token_digest(candidate);
        {
            let mut guard = self.inner.sessions.write().await;
            guard.remove(&digest);
        }
        let mut tickets = self.inner.media_tickets.write().await;
        tickets.retain(|_, entry| entry.session_id_digest != Some(digest));
        drop(tickets);
        let mut sandbox_tokens = self.inner.gfx_sandbox_tokens.write().await;
        sandbox_tokens.retain(|_, entry| entry.session_id_digest != Some(digest));
    }
}

fn log_level_rank(level: LogLevel) -> u8 {
    match level {
        LogLevel::Debug => 0,
        LogLevel::Info => 1,
        LogLevel::Warn => 2,
        LogLevel::Error => 3,
    }
}

fn find_ascii_ci(haystack: &str, needle_lower: &[u8]) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle_lower.len();
    if n == 0 || h.len() < n {
        return None;
    }
    for i in 0..=h.len() - n {
        if h[i..i + n]
            .iter()
            .zip(needle_lower.iter())
            .all(|(a, b)| a.to_ascii_lowercase() == *b)
        {
            return Some(i);
        }
    }
    None
}

fn find_auth_scheme_ci(haystack: &str, scheme_lower: &[u8]) -> Option<(usize, usize)> {
    let h = haystack.as_bytes();
    let n = scheme_lower.len();
    if n == 0 || h.len() <= n {
        return None;
    }
    for i in 0..=h.len() - n - 1 {
        if i > 0 && (h[i - 1].is_ascii_alphanumeric() || h[i - 1] == b'_') {
            continue;
        }
        if h[i..i + n]
            .iter()
            .zip(scheme_lower.iter())
            .all(|(a, b)| a.to_ascii_lowercase() == *b)
        {
            let mut j = i + n;
            while j < h.len() && matches!(h[j], b' ' | b'\t') {
                j += 1;
            }
            if j > i + n {
                return Some((i, j));
            }
        }
    }
    None
}

#[derive(Clone, Copy)]
enum SecretKind {
    OpenRouterKey,
    BearerAuth,
    BasicAuth,
    SolarisSession,
    TicketParam,
    SolarisTicketProto,
    AmzSignature,
    AmzSecurityToken,
}

fn sanitize_log_text(raw: &str, max_chars: usize) -> String {
    // Cap raw scan length first on a valid UTF-8 char boundary to bound CPU/memory on huge payloads
    let scan_limit_chars = max_chars.saturating_mul(8).max(256);
    let mut was_pre_truncated = false;
    let bounded = match raw.char_indices().nth(scan_limit_chars) {
        Some((byte_idx, _)) => {
            was_pre_truncated = true;
            &raw[..byte_idx]
        }
        None => raw,
    };

    // Redact accidental OpenRouter API keys, auth headers, sessions, tickets, and AWS signatures
    let mut scrubbed = String::with_capacity(bounded.len().min(max_chars.saturating_add(32)));
    let mut rest = bounded;
    while !rest.is_empty() {
        let mut earliest: Option<(usize, usize, SecretKind)> = None;
        let mut consider = |start: usize, val_start: usize, kind: SecretKind| {
            if earliest.is_none_or(|(best_start, _, _)| start < best_start) {
                earliest = Some((start, val_start, kind));
            }
        };

        if let Some(i) = find_ascii_ci(rest, b"sk-or-") {
            consider(i, i + 6, SecretKind::OpenRouterKey);
        }
        if let Some((i, val_start)) = find_auth_scheme_ci(rest, b"bearer") {
            consider(i, val_start, SecretKind::BearerAuth);
        }
        if let Some((i, val_start)) = find_auth_scheme_ci(rest, b"basic") {
            consider(i, val_start, SecretKind::BasicAuth);
        }
        if let Some(i) = find_ascii_ci(rest, b"solaris_session=") {
            consider(i, i + "solaris_session=".len(), SecretKind::SolarisSession);
        }
        if let Some(i) = find_ascii_ci(rest, b"ticket=") {
            consider(i, i + "ticket=".len(), SecretKind::TicketParam);
        }
        if let Some(i) = find_ascii_ci(rest, b"solaris.ticket.") {
            consider(
                i,
                i + "solaris.ticket.".len(),
                SecretKind::SolarisTicketProto,
            );
        }
        if let Some(i) = find_ascii_ci(rest, b"x-amz-signature=") {
            consider(i, i + "x-amz-signature=".len(), SecretKind::AmzSignature);
        }
        if let Some(i) = find_ascii_ci(rest, b"x-amz-security-token=") {
            consider(
                i,
                i + "x-amz-security-token=".len(),
                SecretKind::AmzSecurityToken,
            );
        }

        let Some((idx, val_start, kind)) = earliest else {
            scrubbed.push_str(rest);
            break;
        };
        scrubbed.push_str(&rest[..idx]);
        let after = &rest[val_start..];
        let (replacement, end) = match kind {
            SecretKind::OpenRouterKey => (
                "<redacted-key>",
                after
                    .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_')))
                    .unwrap_or(after.len()),
            ),
            SecretKind::BearerAuth => (
                "Bearer <redacted>",
                after
                    .find(|c: char| {
                        c.is_whitespace()
                            || matches!(c, '"' | '\'' | ',' | '}' | ';' | '&' | ')' | ']')
                    })
                    .unwrap_or(after.len()),
            ),
            SecretKind::BasicAuth => (
                "Basic <redacted>",
                after
                    .find(|c: char| {
                        c.is_whitespace()
                            || matches!(c, '"' | '\'' | ',' | '}' | ';' | '&' | ')' | ']')
                    })
                    .unwrap_or(after.len()),
            ),
            SecretKind::SolarisSession => (
                "solaris_session=<redacted>",
                after
                    .find(|c: char| {
                        c.is_whitespace()
                            || matches!(c, ';' | '&' | '"' | '\'' | ',' | '}' | ')' | ']')
                    })
                    .unwrap_or(after.len()),
            ),
            SecretKind::TicketParam => (
                "ticket=<redacted>",
                after
                    .find(|c: char| {
                        c.is_whitespace()
                            || matches!(c, '&' | ';' | '"' | '\'' | ',' | '}' | ')' | ']' | '#')
                    })
                    .unwrap_or(after.len()),
            ),
            SecretKind::SolarisTicketProto => (
                "solaris.ticket.<redacted>",
                after
                    .find(|c: char| {
                        c.is_whitespace()
                            || matches!(c, ',' | ';' | '"' | '\'' | '}' | ')' | ']' | '&')
                    })
                    .unwrap_or(after.len()),
            ),
            SecretKind::AmzSignature => (
                "X-Amz-Signature=<redacted>",
                after
                    .find(|c: char| {
                        c.is_whitespace()
                            || matches!(c, '&' | ';' | '"' | '\'' | ',' | '}' | ')' | ']' | '#')
                    })
                    .unwrap_or(after.len()),
            ),
            SecretKind::AmzSecurityToken => (
                "X-Amz-Security-Token=<redacted>",
                after
                    .find(|c: char| {
                        c.is_whitespace()
                            || matches!(c, '&' | ';' | '"' | '\'' | ',' | '}' | ')' | ']' | '#')
                    })
                    .unwrap_or(after.len()),
            ),
        };
        scrubbed.push_str(replacement);
        rest = &after[end..];
    }

    if scrubbed.chars().count() > max_chars {
        let mut out: String = scrubbed.chars().take(max_chars).collect();
        out.push_str("… [truncated]");
        out
    } else if was_pre_truncated {
        scrubbed.push_str("… [truncated]");
        scrubbed
    } else {
        scrubbed
    }
}

fn generate_opaque_token() -> String {
    let rng = SystemRandom::new();
    let mut bytes = [0u8; 32];
    if rng.fill(&mut bytes).is_ok() {
        URL_SAFE_NO_PAD.encode(bytes)
    } else {
        format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
    }
}

async fn issue_bounded_token(
    store: &RwLock<HashMap<[u8; 32], DateTime<Utc>>>,
    ttl: Duration,
) -> String {
    let now = Utc::now();
    let token = generate_opaque_token();
    let digest = token_digest(&token);
    let expires = now + ttl;
    let mut guard = store.write().await;
    guard.retain(|_, exp| *exp > now);
    while guard.len() >= MAX_EPHEMERAL_TOKENS {
        if let Some(oldest) = guard.iter().min_by_key(|(_, exp)| **exp).map(|(k, _)| *k) {
            guard.remove(&oldest);
        } else {
            break;
        }
    }
    guard.insert(digest, expires);
    token
}

async fn verify_bounded_token(
    store: &RwLock<HashMap<[u8; 32], DateTime<Utc>>>,
    candidate: &str,
) -> bool {
    if candidate.is_empty() {
        return false;
    }
    let digest = token_digest(candidate);
    let now = Utc::now();
    let guard = store.read().await;
    guard.get(&digest).is_some_and(|exp| *exp > now)
}

pub fn is_loopback_host(host: &str) -> bool {
    let trimmed_host = host.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed_host.eq_ignore_ascii_case("localhost") {
        true
    } else if let Ok(ip) = trimmed_host.parse::<std::net::IpAddr>() {
        ip.is_loopback()
    } else {
        false
    }
}

pub fn validate_bind_auth(host: &str, auth_token: Option<&str>) -> Result<(), std::io::Error> {
    let is_loopback = is_loopback_host(host);
    let has_non_empty_token = auth_token.is_some_and(|t| !t.trim().is_empty());
    if !is_loopback && !has_non_empty_token {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "auth_token is required when binding outside loopback",
        ));
    }
    Ok(())
}

static CT_KEY: LazyLock<ring::hmac::Key> = LazyLock::new(|| {
    let rng = SystemRandom::new();
    ring::hmac::Key::generate(ring::hmac::HMAC_SHA256, &rng).unwrap_or_else(|_| {
        ring::hmac::Key::new(ring::hmac::HMAC_SHA256, b"solaris-constant-time-key")
    })
});

fn token_digest(token: &str) -> [u8; 32] {
    let tag = ring::hmac::sign(&CT_KEY, token.as_bytes());
    let mut out = [0u8; 32];
    out.copy_from_slice(tag.as_ref());
    out
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let tag_a = ring::hmac::sign(&CT_KEY, a);
    ring::hmac::verify(&CT_KEY, b, tag_a.as_ref()).is_ok()
}

pub fn validate_safe_id(id: &str) -> Result<(), (StatusCode, String)> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("invalid identifier '{id}': expected 1..=64 ASCII [a-zA-Z0-9_-]"),
        ));
    }
    Ok(())
}

pub fn map_core_error(err: solaris_core_ir::CoreError) -> (StatusCode, String) {
    use solaris_core_ir::CoreError;
    let status = match &err {
        CoreError::TrackNotFound(_) | CoreError::ClipNotFound(_) | CoreError::MediaNotFound(_) => {
            StatusCode::NOT_FOUND
        }
        CoreError::TrackLocked { .. } => StatusCode::CONFLICT,
        CoreError::InvalidOperation(_) | CoreError::NothingToUndo | CoreError::NothingToRedo => {
            StatusCode::BAD_REQUEST
        }
        CoreError::Persistence(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, err.to_string())
}

fn collect_timeline_command_validation(
    cmd: &TimelineCommand,
    paths: &mut Vec<String>,
) -> Result<(), (StatusCode, String)> {
    match cmd {
        TimelineCommand::AddMedia { asset } => {
            if !asset.path.trim().is_empty() {
                paths.push(asset.path.clone());
            }
            if let Some(proxy) = &asset.intelligence.proxy_path
                && !proxy.trim().is_empty()
            {
                paths.push(proxy.clone());
            }
        }
        TimelineCommand::UpdateMediaIntelligence { intelligence, .. } => {
            if let Some(proxy) = &intelligence.proxy_path
                && !proxy.trim().is_empty()
            {
                paths.push(proxy.clone());
            }
        }
        TimelineCommand::SetColorGrade { grade, .. } => {
            if let Some(lut) = &grade.lut_path
                && !lut.trim().is_empty()
            {
                paths.push(lut.clone());
            }
        }
        TimelineCommand::PlaceClip { clip, .. } => match &clip.payload {
            ClipKind::Grade { grade } => {
                if let Some(lut) = &grade.lut_path
                    && !lut.trim().is_empty()
                {
                    paths.push(lut.clone());
                }
            }
            ClipKind::Gfx { gfx } => {
                if let Some(html) = &gfx.inline_html {
                    let lint = lint_gfx_html(html);
                    if !lint.valid {
                        return Err((
                            StatusCode::BAD_REQUEST,
                            format!("GFX HTML failed lint: {}", lint.errors.join("; ")),
                        ));
                    }
                }
            }
            _ => {}
        },
        TimelineCommand::PlaceGfx { gfx, .. } => {
            if let Some(html) = &gfx.inline_html {
                let lint = lint_gfx_html(html);
                if !lint.valid {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        format!("GFX HTML failed lint: {}", lint.errors.join("; ")),
                    ));
                }
            }
        }
        _ => {}
    }
    Ok(())
}

pub fn map_storage_error(err: MediaError) -> (StatusCode, String) {
    let msg = err.to_string();
    let detail = match &err {
        MediaError::StorageError(inner) => inner.as_str(),
        _ => msg.as_str(),
    };
    let lower = detail.to_ascii_lowercase();
    let status = if lower.contains("escapes workspace")
        || lower.contains("not allowed")
        || lower.contains("bucket mismatch")
        || lower.contains("denied")
    {
        StatusCode::FORBIDDEN
    } else if lower.contains("no such file") || lower.contains("not found") || lower.contains("404")
    {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::BAD_REQUEST
    };
    (status, msg)
}

pub const ASSET_STAGE_MAX_CONCURRENCY: usize = 8;

/// A JSON file that has been serialized, written to a hidden `.tmp` path, and
/// durably synced via `sync_all`, ready to be atomically renamed into place.
#[derive(Debug)]
pub struct StagedJsonFile {
    pub tmp_path: PathBuf,
    pub target_path: PathBuf,
    committed: bool,
}

impl Drop for StagedJsonFile {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_file(&self.tmp_path);
        }
    }
}

impl StagedJsonFile {
    /// Atomically renames the synced temporary file into its target path.
    /// Removes the temporary file if the rename fails.
    pub fn commit(mut self) -> Result<(), String> {
        self.committed = true;
        if let Err(err) = fs::rename(&self.tmp_path, &self.target_path) {
            let _ = fs::remove_file(&self.tmp_path);
            return Err(err.to_string());
        }
        Ok(())
    }

    /// Removes the staged temporary file without committing it.
    pub fn discard(mut self) {
        self.committed = true;
        let _ = fs::remove_file(&self.tmp_path);
    }
}

/// Serializes `value` as pretty JSON, writes it to a hidden `.tmp` file next to
/// `path`, and calls `sync_all()` without renaming it into place.
pub fn stage_json_file<T: serde::Serialize>(
    value: &T,
    path: &Path,
) -> Result<StagedJsonFile, String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("data.json");
    let tmp = path.with_file_name(format!(".{file_name}.{}.tmp", Uuid::new_v4()));
    let raw = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    {
        use std::io::Write;
        let mut f = fs::File::create(&tmp).map_err(|e| e.to_string())?;
        if let Err(err) = f.write_all(raw.as_bytes()).and_then(|_| f.sync_all()) {
            let _ = fs::remove_file(&tmp);
            return Err(err.to_string());
        }
    }
    Ok(StagedJsonFile {
        tmp_path: tmp,
        target_path: path.to_path_buf(),
        committed: false,
    })
}

pub async fn stage_json_file_async<T: serde::Serialize + Send + 'static>(
    value: T,
    path: PathBuf,
) -> Result<StagedJsonFile, String> {
    tokio::task::spawn_blocking(move || stage_json_file(&value, &path))
        .await
        .map_err(|e| format!("disk write task error: {e}"))?
}

/// Stages a batch of JSON files with bounded blocking concurrency, preserving
/// input order. If any item fails to stage, all already-staged `.tmp` files are
/// removed before returning the error.
pub async fn stage_json_files_batch<T: serde::Serialize + Send + 'static>(
    items: Vec<(T, PathBuf)>,
    max_concurrency: usize,
) -> Result<Vec<StagedJsonFile>, String> {
    let count = items.len();
    if count == 0 {
        return Ok(Vec::new());
    }

    let semaphore = Arc::new(Semaphore::new(max_concurrency.max(1)));
    let failed = Arc::new(AtomicBool::new(false));
    let mut join_set = tokio::task::JoinSet::new();

    for (idx, (value, path)) in items.into_iter().enumerate() {
        let sem = Arc::clone(&semaphore);
        let failed_flag = Arc::clone(&failed);
        join_set.spawn(async move {
            let _permit = sem
                .acquire_owned()
                .await
                .map_err(|e| format!("staging semaphore closed: {e}"))?;
            if failed_flag.load(Ordering::Acquire) {
                return Err("batch staging aborted after earlier failure".to_string());
            }
            match stage_json_file_async(value, path).await {
                Ok(staged) => Ok((idx, staged)),
                Err(err) => {
                    failed_flag.store(true, Ordering::Release);
                    Err(err)
                }
            }
        });
    }

    let mut ordered: Vec<Option<StagedJsonFile>> = (0..count).map(|_| None).collect();
    let mut first_err: Option<String> = None;

    while let Some(res) = join_set.join_next().await {
        match res {
            Ok(Ok((idx, staged))) => {
                ordered[idx] = Some(staged);
            }
            Ok(Err(err)) => {
                failed.store(true, Ordering::Release);
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
            Err(join_err) => {
                failed.store(true, Ordering::Release);
                if first_err.is_none() {
                    first_err = Some(format!("staging task join error: {join_err}"));
                }
            }
        }
    }

    if let Some(err) = first_err {
        let to_cleanup: Vec<StagedJsonFile> = ordered.into_iter().flatten().collect();
        if !to_cleanup.is_empty() {
            let _ = tokio::task::spawn_blocking(move || {
                for file in to_cleanup {
                    file.discard();
                }
            })
            .await;
        }
        return Err(err);
    }

    Ok(ordered
        .into_iter()
        .map(|slot| slot.expect("every staged item must be populated on success"))
        .collect())
}

pub fn save_json_atomic<T: serde::Serialize>(value: &T, path: &Path) -> Result<(), String> {
    stage_json_file(value, path)?.commit()
}

pub async fn save_json_atomic_async<T: serde::Serialize + Send + 'static>(
    value: T,
    path: PathBuf,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || save_json_atomic(&value, &path))
        .await
        .map_err(|e| format!("disk write task error: {e}"))?
}

fn load_persisted_credentials(workspace_dir: &Path) -> PersistedAgentCredentials {
    let path = workspace_dir.join(AGENT_CREDENTIALS_FILE);
    let Ok(raw) = fs::read_to_string(&path) else {
        return PersistedAgentCredentials::default();
    };
    match serde_json::from_str::<PersistedAgentCredentials>(&raw) {
        Ok(creds) => creds,
        Err(err) => {
            tracing::warn!(
                path = %path.display(),
                "ignoring malformed local agent credentials file on startup: {err}"
            );
            PersistedAgentCredentials::default()
        }
    }
}

fn save_persisted_credentials_atomic(
    workspace_dir: &Path,
    creds: &PersistedAgentCredentials,
) -> std::io::Result<()> {
    let path = workspace_dir.join(AGENT_CREDENTIALS_FILE);
    if creds.openrouter_api_key.is_none() && creds.default_model.is_none() {
        match fs::remove_file(&path) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
        }
    }

    fs::create_dir_all(workspace_dir)?;
    let bytes = serde_json::to_vec_pretty(creds)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = workspace_dir.join(format!(
        ".{AGENT_CREDENTIALS_FILE}.{}.tmp",
        Uuid::new_v4().simple()
    ));

    let write_res = (|| -> std::io::Result<()> {
        use std::io::Write as _;
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, &path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_log_text_redacts_all_secret_patterns() {
        let sample = concat!(
            "key=sk-or-v1-abc123_XYZ ",
            "auth1=bearer   \tSuperSecretToken123 ",
            "auth2=BEARER my_tok ",
            "basic=Basic dXNlcjpwYXNz ",
            "cookie=solaris_session=sess_999; other=1 ",
            "url=/api/v1/media?ticket=tkt_abc&x=1 ",
            "proto=solaris.ticket.ws_tok_42,json ",
            "s3=https://b.s3.amazonaws.com/f?X-Amz-Signature=deadbeef01&X-Amz-Security-Token=IQoJb3JpZ2lu%2Fabc&foo=bar ",
            "cupbearer safe_word"
        );
        let out = sanitize_log_text(sample, 4000);
        assert!(out.contains("key=<redacted-key>"));
        assert!(!out.contains("abc123_XYZ"));
        assert!(out.contains("auth1=Bearer <redacted>"));
        assert!(!out.contains("SuperSecretToken123"));
        assert!(out.contains("auth2=Bearer <redacted>"));
        assert!(!out.contains("my_tok"));
        assert!(out.contains("basic=Basic <redacted>"));
        assert!(!out.contains("dXNlcjpwYXNz"));
        assert!(out.contains("cookie=solaris_session=<redacted>; other=1"));
        assert!(!out.contains("sess_999"));
        assert!(out.contains("url=/api/v1/media?ticket=<redacted>&x=1"));
        assert!(!out.contains("tkt_abc"));
        assert!(out.contains("proto=solaris.ticket.<redacted>,json"));
        assert!(!out.contains("ws_tok_42"));
        assert!(out.contains("X-Amz-Signature=<redacted>&X-Amz-Security-Token=<redacted>&foo=bar"));
        assert!(!out.contains("deadbeef01"));
        assert!(!out.contains("IQoJb3JpZ2lu"));
        // Word-boundary check preserves non-header words like "cupbearer"
        assert!(out.contains("cupbearer safe_word"));
    }

    #[test]
    fn sanitize_log_text_caps_huge_utf8_input_safely() {
        let huge = "🔥".repeat(5000);
        let out = sanitize_log_text(&huge, 32);
        assert!(out.ends_with("… [truncated]"));
        assert!(out.chars().count() <= 32 + "… [truncated]".chars().count());
    }

    #[test]
    fn list_logs_respects_zero_limit_and_chronological_order() {
        let dir = std::env::temp_dir().join(format!("solaris_state_logs_{}", Uuid::new_v4()));
        let cfg = ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        };
        let state = AppState::initialize(&cfg).expect("init state");
        for i in 0..5 {
            state.push_log(LogEntry {
                id: format!("log-{i}"),
                timestamp: Utc::now(),
                level: if i % 2 == 0 {
                    LogLevel::Info
                } else {
                    LogLevel::Error
                },
                source: "test".into(),
                project_id: Some("p1".into()),
                run_id: None,
                agent_id: None,
                message: format!("msg {i}"),
                details: None,
            });
        }
        assert!(state.list_logs(Some("p1"), None, 0).is_empty());
        let last_two = state.list_logs(Some("p1"), None, 2);
        assert_eq!(last_two.len(), 2);
        assert_eq!(last_two[0].message, "msg 3");
        assert_eq!(last_two[1].message, "msg 4");

        let errors_only = state.list_logs(Some("p1"), Some(LogLevel::Error), 10);
        assert_eq!(errors_only.len(), 2);
        assert_eq!(errors_only[0].message, "msg 1");
        assert_eq!(errors_only[1].message, "msg 3");

        state.clear_logs(Some("p1"));
        assert!(state.list_logs(Some("p1"), None, 10).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn agent_credentials_persist_atomically_across_restarts_with_owner_only_mode() {
        let dir = std::env::temp_dir().join(format!("solaris_state_creds_{}", Uuid::new_v4()));
        let cfg = ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        };

        let state_first = AppState::initialize(&cfg).expect("init first state");
        state_first
            .update_agent_credentials(
                Some(Some("sk-or-v1-persisted-test-key".to_string())),
                Some(Some("google/gemini-4-hydrogen".to_string())),
            )
            .await
            .expect("persist key and model");
        assert!(state_first.inner.openrouter.is_configured());
        assert_eq!(
            state_first
                .inner
                .openrouter
                .config()
                .default_model
                .as_deref(),
            Some("google/gemini-4-hydrogen")
        );

        let cred_path = dir.join(AGENT_CREDENTIALS_FILE);
        assert!(cred_path.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&cred_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "credentials file must be owner-only 0600");
        }

        // Simulate a server restart (`cargo run -p solaris-server`) in the same workspace
        let loaded = load_persisted_credentials(&dir);
        assert_eq!(
            loaded.openrouter_api_key.as_deref(),
            Some("sk-or-v1-persisted-test-key")
        );
        assert_eq!(
            loaded.default_model.as_deref(),
            Some("google/gemini-4-hydrogen")
        );
        let state_restarted = AppState::initialize(&cfg).expect("init restarted state");
        assert!(state_restarted.inner.openrouter.is_configured());
        assert_eq!(
            state_restarted
                .inner
                .openrouter
                .config()
                .default_model
                .as_deref(),
            Some("google/gemini-4-hydrogen")
        );

        // Clearing API key preserves saved default_model
        state_restarted
            .update_agent_credentials(Some(None), None)
            .await
            .expect("clear api key only");
        assert!(!state_restarted.inner.openrouter.is_configured());
        assert_eq!(
            state_restarted
                .inner
                .openrouter
                .config()
                .default_model
                .as_deref(),
            Some("google/gemini-4-hydrogen")
        );
        let after_key_clear = load_persisted_credentials(&dir);
        assert!(after_key_clear.openrouter_api_key.is_none());
        assert_eq!(
            after_key_clear.default_model.as_deref(),
            Some("google/gemini-4-hydrogen")
        );

        // Clearing default_model too removes the credentials file cleanly
        state_restarted
            .update_agent_credentials(None, Some(None))
            .await
            .expect("clear model too");
        assert!(!cred_path.exists());
        assert!(
            state_restarted
                .inner
                .openrouter
                .config()
                .default_model
                .is_none()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_dismissed_starters_is_quarantined_and_logged() {
        let dir =
            std::env::temp_dir().join(format!("solaris_corrupt_dismissed_{}", Uuid::new_v4()));
        let assets_dir = dir.join("assets");
        fs::create_dir_all(&assets_dir).expect("create assets dir");
        fs::write(assets_dir.join(DISMISSED_STARTERS_FILE), "{not valid json").expect("write bad");

        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        assert!(!assets_dir.join(DISMISSED_STARTERS_FILE).exists());
        let has_backup = fs::read_dir(&assets_dir)
            .expect("read assets dir")
            .flatten()
            .any(|e| {
                e.file_name().to_str().is_some_and(|n| {
                    n.starts_with(".dismissed_starters.corrupt-") && n.ends_with(".json")
                })
            });
        assert!(
            has_backup,
            "corrupt dismissed starters file must be moved aside"
        );
        assert!(
            state
                .list_logs(None, Some(LogLevel::Warn), 10)
                .iter()
                .any(|l| {
                    l.source == "assets" && l.message.contains("Corrupt .dismissed_starters.json")
                })
        );
        assert_eq!(
            state.inner.assets.blocking_read().len(),
            starter_code_assets().len()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn delete_asset_persists_dismissal_before_removal_and_emits_events() {
        let dir = std::env::temp_dir().join(format!("solaris_asset_events_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");
        let mut rx = state.inner.events_tx.subscribe();

        state
            .delete_asset("stat-card-solar")
            .await
            .expect("delete starter");
        let ev = rx.recv().await.expect("deleted event");
        let decoded = ev.decode_envelope().expect("decode deleted event");
        assert!(matches!(
            decoded.payload,
            EngineEvent::AssetsChanged { ref action, ref asset_id }
            if action == "deleted" && asset_id.as_deref() == Some("stat-card-solar")
        ));
        assert!(
            !state
                .inner
                .assets
                .read()
                .await
                .contains_key("stat-card-solar")
        );
        assert!(
            state
                .inner
                .dismissed_starters
                .read()
                .await
                .contains("stat-card-solar")
        );

        // Restarting keeps the starter deleted.
        let restarted = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("restarted state");
        assert!(
            !restarted
                .inner
                .assets
                .read()
                .await
                .contains_key("stat-card-solar")
        );

        // Restoring re-seeds it and emits restored.
        let mut rx2 = restarted.inner.events_tx.subscribe();
        let (restored_count, _) = restarted.restore_starter_assets().await.expect("restore");
        assert_eq!(restored_count, 1);
        let ev2 = rx2.recv().await.expect("restored event");
        let decoded2 = ev2.decode_envelope().expect("decode restored event");
        assert!(matches!(
            decoded2.payload,
            EngineEvent::AssetsChanged { ref action, asset_id: None }
            if action == "restored"
        ));
        assert!(
            restarted
                .inner
                .assets
                .read()
                .await
                .contains_key("stat-card-solar")
        );

        // Re-saving a dismissed starter via undismiss_starter_locked un-dismisses it.
        restarted
            .delete_asset("stat-card-solar")
            .await
            .expect("delete again");
        {
            let _lock = restarted.inner.asset_persist_lock.lock().await;
            restarted
                .undismiss_starter_locked("stat-card-solar")
                .await
                .expect("undismiss");
        }
        assert!(
            !restarted
                .inner
                .dismissed_starters
                .read()
                .await
                .contains("stat-card-solar")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn stage_json_files_batch_preserves_order_and_cleans_up_tmp_files_on_failure() {
        #[derive(Clone)]
        struct MaybeFailPayload {
            id: usize,
            should_fail: bool,
        }

        impl serde::Serialize for MaybeFailPayload {
            fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
            where
                S: serde::Serializer,
            {
                if self.should_fail {
                    return Err(serde::ser::Error::custom("injected serialize failure"));
                }
                #[derive(serde::Serialize)]
                struct Inner {
                    id: usize,
                }
                Inner { id: self.id }.serialize(serializer)
            }
        }

        let dir = std::env::temp_dir().join(format!("solaris_stage_batch_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("create temp dir");

        let count_tmp_files = |path: &Path| -> usize {
            fs::read_dir(path)
                .expect("read dir")
                .flatten()
                .filter(|e| {
                    e.file_name()
                        .to_str()
                        .is_some_and(|name| name.ends_with(".tmp"))
                })
                .count()
        };

        // 1. Success path: order preserved, tmp files created, commit moves into place.
        let ok_items: Vec<(MaybeFailPayload, PathBuf)> = (0..12)
            .map(|id| {
                (
                    MaybeFailPayload {
                        id,
                        should_fail: false,
                    },
                    dir.join(format!("item-{id:02}.json")),
                )
            })
            .collect();
        let staged = stage_json_files_batch(ok_items, ASSET_STAGE_MAX_CONCURRENCY)
            .await
            .expect("stage ok batch");
        assert_eq!(staged.len(), 12);
        assert_eq!(count_tmp_files(&dir), 12);
        for (idx, file) in staged.iter().enumerate() {
            assert_eq!(file.target_path, dir.join(format!("item-{idx:02}.json")));
            assert!(!file.target_path.exists());
        }
        for file in staged {
            file.commit().expect("commit staged file");
        }
        assert_eq!(count_tmp_files(&dir), 0);
        for idx in 0..12 {
            assert!(dir.join(format!("item-{idx:02}.json")).exists());
        }

        // 2. Injected serialize failure cleans up all staged .tmp files.
        let fail_ser_dir = dir.join("fail_ser");
        fs::create_dir_all(&fail_ser_dir).expect("create fail_ser dir");
        let ser_items: Vec<(MaybeFailPayload, PathBuf)> = (0..16)
            .map(|id| {
                (
                    MaybeFailPayload {
                        id,
                        should_fail: id == 10,
                    },
                    fail_ser_dir.join(format!("item-{id:02}.json")),
                )
            })
            .collect();
        let err = stage_json_files_batch(ser_items, ASSET_STAGE_MAX_CONCURRENCY)
            .await
            .expect_err("injected serialize failure must fail batch");
        assert!(err.contains("injected serialize failure"));
        assert_eq!(
            count_tmp_files(&fail_ser_dir),
            0,
            "all staged .tmp files must be cleaned up on serialize failure"
        );

        // 3. Filesystem failure (parent is a regular file) cleans up all staged .tmp files.
        let fail_fs_dir = dir.join("fail_fs");
        fs::create_dir_all(&fail_fs_dir).expect("create fail_fs dir");
        let blocker_file = fail_fs_dir.join("not_a_dir");
        fs::write(&blocker_file, b"blocker").expect("write blocker file");
        let mut fs_items: Vec<(MaybeFailPayload, PathBuf)> = (0..10)
            .map(|id| {
                (
                    MaybeFailPayload {
                        id,
                        should_fail: false,
                    },
                    fail_fs_dir.join(format!("ok-{id:02}.json")),
                )
            })
            .collect();
        fs_items.push((
            MaybeFailPayload {
                id: 99,
                should_fail: false,
            },
            blocker_file.join("impossible.json"),
        ));
        stage_json_files_batch(fs_items, ASSET_STAGE_MAX_CONCURRENCY)
            .await
            .expect_err("filesystem failure must fail batch");
        assert_eq!(
            count_tmp_files(&fail_fs_dir),
            0,
            "all staged .tmp files must be cleaned up on filesystem failure"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn undismiss_starters_batch_locked_writes_at_most_once() {
        let dir = std::env::temp_dir().join(format!("solaris_batch_undismiss_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let starters: Vec<String> = starter_code_assets()
            .into_iter()
            .take(3)
            .map(|s| s.id)
            .collect();
        for id in &starters {
            state.delete_asset(id).await.expect("delete starter");
        }

        // Batch with no matching dismissed IDs must perform 0 writes.
        let writes_before_noop = state.dismissed_starters_writes();
        {
            let _lock = state.inner.asset_persist_lock.lock().await;
            state
                .undismiss_starters_batch_locked(&["custom-non-starter".to_string()])
                .await
                .expect("noop batch undismiss");
        }
        assert_eq!(state.dismissed_starters_writes(), writes_before_noop);

        // Batch with 3 dismissed IDs + 1 custom ID must perform exactly 1 write.
        let writes_before_batch = state.dismissed_starters_writes();
        let mut batch = starters.clone();
        batch.push("custom-non-starter".to_string());
        {
            let _lock = state.inner.asset_persist_lock.lock().await;
            state
                .undismiss_starters_batch_locked(&batch)
                .await
                .expect("batch undismiss");
        }
        assert_eq!(state.dismissed_starters_writes(), writes_before_batch + 1);
        assert!(state.inner.dismissed_starters.read().await.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn initialize_backfills_missing_t2_on_legacy_projects() {
        let dir = std::env::temp_dir().join(format!("solaris_legacy_t2_{}", Uuid::new_v4()));
        let projects_dir = dir.join("projects");
        fs::create_dir_all(&projects_dir).expect("create projects dir");

        let mut legacy =
            Project::new_default("legacy_srv", solaris_core_ir::AspectPreset::Vertical9x16);
        legacy.tracks.retain(|t| t.id != "t2");
        assert_eq!(legacy.tracks.len(), 7);
        let pid = legacy.id.clone();
        save_project_atomic(&legacy, &projects_dir.join(format!("{pid}.json")))
            .expect("save legacy project");

        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");
        let guard = state.inner.projects.blocking_read();
        let loaded = guard.get(&pid).expect("project loaded").project();
        assert_eq!(loaded.tracks.len(), 8);
        let codes: Vec<&str> = loaded.tracks.iter().map(|t| t.code.as_str()).collect();
        assert_eq!(codes, vec!["T2", "T1", "G1", "V2", "V1", "FX", "A1", "A2"]);

        drop(guard);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn broadcast_serializes_once_for_20_subscribers_and_zero_when_idle() {
        let dir = std::env::temp_dir().join(format!("solaris_ws_broadcast_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let mut project = Project::new_default(
            "Broadcast Bench",
            solaris_core_ir::AspectPreset::Landscape16x9,
        );
        let pid = project.id.clone();
        let mut heavy_intel = solaris_core_ir::MediaIntelligenceManifest {
            analyzed: true,
            duration_sec: 60.0,
            width: Some(1920),
            height: Some(1080),
            fps: Some(30.0),
            has_audio: true,
            ..Default::default()
        };
        heavy_intel.waveform_peaks = vec![0.5; 4000];
        heavy_intel.transcript = (0..400)
            .map(|i| solaris_core_ir::TranscriptWord {
                word: format!("tok{i}"),
                start_sec: i as f64 * 0.1,
                end_sec: (i + 1) as f64 * 0.1,
            })
            .collect();
        project.media_pool.push(solaris_core_ir::MediaAsset {
            id: "media-1".to_string(),
            name: "a_roll.mp4".to_string(),
            kind: solaris_core_ir::MediaKind::Video,
            role_hint: "a_roll".to_string(),
            path: "/tmp/a_roll.mp4".to_string(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(heavy_intel),
        });
        let mut engine = ProjectEngine::new(project);

        // 0 subscribers -> 0 JSON serializations
        let (_, ev_idle) = engine
            .apply(
                TimelineCommand::SetTrackFlags {
                    track_id: "v1".to_string(),
                    muted: Some(true),
                    solo: None,
                    locked: None,
                },
                solaris_core_ir::CommandMeta::default(),
            )
            .expect("apply idle op");
        state.emit(ev_idle);
        assert_eq!(state.ws_json_serializations(), 0);

        // Connect 20 subscribers
        let mut subscribers: Vec<_> = (0..20).map(|_| state.inner.events_tx.subscribe()).collect();

        let (_, ev_clip) = engine
            .apply(
                TimelineCommand::PlaceClip {
                    track_id: "v1".to_string(),
                    clip: solaris_core_ir::Clip {
                        id: "clip-1".to_string(),
                        label: "Opening".to_string(),
                        start_sec: 0.0,
                        duration_sec: 4.0,
                        source_in_sec: 0.0,
                        transform: solaris_core_ir::Transform2D::default(),
                        audio: solaris_core_ir::AudioSettings::default(),
                        payload: ClipKind::Media {
                            media_id: "media-1".to_string(),
                            ken_burns: false,
                        },
                        transition_in: None,
                        playback_rate: None,
                        speed_ramp: None,
                    },
                },
                solaris_core_ir::CommandMeta::default(),
            )
            .expect("apply place_clip");

        state.emit(ev_clip);
        assert_eq!(
            state.ws_json_serializations(),
            1,
            "20 connected subscribers must share a single JSON serialization"
        );

        let first = subscribers[0].recv().await.expect("sub 0 recv");
        assert!(first.matches_project(Some(&pid)));
        assert!(!first.matches_project(Some("other-project")));
        assert!(first.matches_project(None));
        assert!(
            !first.as_str().contains("waveform_peaks")
                && !first.as_str().contains("transcript")
                && !first.as_str().contains("media_pool"),
            "clip OpCommitted frame must exclude media_pool waveforms and transcripts"
        );

        for (idx, rx) in subscribers.iter_mut().enumerate().skip(1) {
            let received = rx.recv().await.expect("subscriber recv");
            assert!(
                Arc::ptr_eq(&first, &received),
                "subscriber {idx} must receive the exact same Arc<BroadcastEvent>"
            );
            assert_eq!(first.as_str(), received.as_str());
        }

        // Workspace-global AssetsChanged reaches every project filter
        state.emit_assets_changed("saved", Some("asset-1"));
        assert_eq!(state.ws_json_serializations(), 2);
        let global_ev = subscribers[0].recv().await.expect("global recv");
        assert!(global_ev.matches_project(Some(&pid)));
        assert!(global_ev.matches_project(Some("any-other-project")));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn benchmark_delta_shared_broadcast_vs_full_project_per_client() {
        let mut project = Project::new_default(
            "Multi-Client Benchmark",
            solaris_core_ir::AspectPreset::Landscape16x9,
        );
        for i in 0..4 {
            let mut intel = solaris_core_ir::MediaIntelligenceManifest {
                analyzed: true,
                duration_sec: 120.0,
                width: Some(1920),
                height: Some(1080),
                fps: Some(30.0),
                has_audio: true,
                ..Default::default()
            };
            intel.waveform_peaks = vec![0.37; 4000];
            intel.transcript = (0..400)
                .map(|w| solaris_core_ir::TranscriptWord {
                    word: format!("speech_{i}_{w}"),
                    start_sec: w as f64 * 0.2,
                    end_sec: (w + 1) as f64 * 0.2,
                })
                .collect();
            project.media_pool.push(solaris_core_ir::MediaAsset {
                id: format!("media-{i}"),
                name: format!("clip_{i}.mp4"),
                kind: solaris_core_ir::MediaKind::Video,
                role_hint: "a_roll".to_string(),
                path: format!("/tmp/clip_{i}.mp4"),
                added_at: Utc::now(),
                intelligence: std::sync::Arc::new(intel),
            });
        }

        let mut engine = ProjectEngine::new(project);
        let subscribers = 20usize;
        let ops = 25usize;

        let mut legacy_bytes = 0usize;
        let mut delta_bytes = 0usize;

        let legacy_start = std::time::Instant::now();
        for i in 0..ops {
            let snap = engine.project().clone();
            let envelope = EngineEventEnvelope::now(EngineEvent::ProjectReset {
                project_id: snap.id.clone(),
                revision: i as u64 + 1,
                reason: "legacy_full_snapshot".to_string(),
                project: Arc::new(snap),
            });
            for _ in 0..subscribers {
                let text = serde_json::to_string(&envelope).expect("legacy serialize");
                legacy_bytes += text.len();
            }
        }
        let legacy_elapsed = legacy_start.elapsed();

        let delta_start = std::time::Instant::now();
        for i in 0..ops {
            let (_, ev) = engine
                .apply(
                    TimelineCommand::PlaceClip {
                        track_id: "v1".to_string(),
                        clip: solaris_core_ir::Clip {
                            id: format!("bench-clip-{i}"),
                            label: format!("Shot {i}"),
                            start_sec: i as f64 * 2.0,
                            duration_sec: 1.8,
                            source_in_sec: 0.0,
                            transform: solaris_core_ir::Transform2D::default(),
                            audio: solaris_core_ir::AudioSettings::default(),
                            payload: ClipKind::Media {
                                media_id: "media-0".to_string(),
                                ken_burns: false,
                            },
                            transition_in: None,
                            playback_rate: None,
                            speed_ramp: None,
                        },
                    },
                    solaris_core_ir::CommandMeta::default(),
                )
                .expect("apply bench clip");
            let frame = Arc::new(
                BroadcastEvent::from_envelope(&EngineEventEnvelope::now(ev))
                    .expect("delta serialize"),
            );
            for _ in 0..subscribers {
                let shared = Arc::clone(&frame);
                delta_bytes += shared.as_str().len();
            }
        }
        let delta_elapsed = delta_start.elapsed();

        eprintln!(
            "WS broadcast benchmark ({ops} ops x {subscribers} clients): \
             legacy={legacy_bytes} bytes ({legacy_elapsed:?}) vs \
             delta_shared={delta_bytes} bytes ({delta_elapsed:?})"
        );
        assert!(
            delta_bytes * 10 < legacy_bytes,
            "delta wire bytes ({delta_bytes}) should be at least 10x smaller than legacy ({legacy_bytes})"
        );
        assert!(
            delta_elapsed < legacy_elapsed,
            "delta shared broadcast ({delta_elapsed:?}) should be faster than legacy per-client full-project serialization ({legacy_elapsed:?})"
        );
    }

    #[tokio::test]
    async fn persist_project_locked_does_not_block_across_distinct_projects() {
        let dir = std::env::temp_dir().join(format!("solaris_persist_parallel_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let mut project_a =
            Project::new_default("project-a", solaris_core_ir::AspectPreset::Vertical9x16);
        let mut project_b =
            Project::new_default("project-b", solaris_core_ir::AspectPreset::Vertical9x16);
        project_a.revision = 1;
        project_b.revision = 1;

        // Seed Project B's per-project lock entry and hold it across Project A's save.
        state
            .persist_project_locked(Arc::new(project_b.clone()))
            .await;
        let lock_b = state.project_persist_lock(&project_b.id);
        let guard_b = lock_b.lock().await;

        // Project A must complete immediately without waiting for Project B's lock.
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            state.persist_project_locked(Arc::new(project_a.clone())),
        )
        .await
        .expect("Project A persistence must not block on Project B's lock");

        let loaded_a =
            load_project(&state.project_file_path(&project_a.id)).expect("load project A");
        assert_eq!(loaded_a.id, project_a.id);
        assert_eq!(loaded_a.revision, 1);

        drop(guard_b);

        // Also verify deleting Project B (including uploads & proxies directories) does not
        // block Project A persistence.
        state
            .inner
            .projects
            .write()
            .await
            .insert(project_b.id.clone(), ProjectEngine::new(project_b.clone()));
        let uploads_b = dir.join("uploads").join(&project_b.id);
        let proxies_b = dir.join("proxies").join(&project_b.id);
        fs::create_dir_all(&uploads_b).expect("create uploads dir");
        fs::create_dir_all(&proxies_b).expect("create proxies dir");
        fs::write(uploads_b.join("clip.bin"), vec![0u8; 64 * 1024]).expect("write upload file");
        fs::write(proxies_b.join("proxy.bin"), vec![0u8; 64 * 1024]).expect("write proxy file");

        project_a.revision = 2;
        let delete_fut = crate::routes::projects::delete_project(
            axum::extract::State(state.clone()),
            axum::extract::Path(project_b.id.clone()),
        );
        let persist_a_fut = state.persist_project_locked(Arc::new(project_a.clone()));
        let (delete_res, ()) = tokio::join!(delete_fut, persist_a_fut);
        assert_eq!(
            delete_res.expect("delete project B"),
            StatusCode::NO_CONTENT
        );
        assert!(!state.project_file_path(&project_b.id).exists());
        assert!(!uploads_b.exists());
        assert!(!proxies_b.exists());

        let loaded_a2 =
            load_project(&state.project_file_path(&project_a.id)).expect("load project A rev 2");
        assert_eq!(loaded_a2.revision, 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn delete_project_file_locked_prevents_in_flight_recreation_and_cleans_map() {
        let dir = std::env::temp_dir().join(format!("solaris_delete_race_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        // Case 1: An in-flight persist_project_locked is already queued on Project B's lock
        // when delete_project_file_locked runs; after both complete, the file must not exist
        // and the map entry must be removed.
        let mut project_b = Project::new_default(
            "race-project-b",
            solaris_core_ir::AspectPreset::Vertical9x16,
        );
        project_b.revision = 1;
        state
            .persist_project_locked(Arc::new(project_b.clone()))
            .await;
        assert!(state.project_file_path(&project_b.id).is_file());

        let lock_b = state.project_persist_lock(&project_b.id);
        let guard_b = lock_b.lock().await;

        let mut project_b_rev2 = project_b.clone();
        project_b_rev2.revision = 2;
        let state_save = state.clone();
        let save_handle = tokio::spawn(async move {
            state_save
                .persist_project_locked(Arc::new(project_b_rev2))
                .await;
        });

        // Wait until save_handle has cloned lock_b from the map and is waiting on lock_b.
        for _ in 0..100 {
            if Arc::strong_count(&lock_b) >= 3 {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(
            Arc::strong_count(&lock_b) >= 3,
            "in-flight save must hold Project B's lock Arc"
        );

        let state_del = state.clone();
        let pid_b = project_b.id.clone();
        let del_handle = tokio::spawn(async move {
            state_del.delete_project_file_locked(&pid_b).await;
        });

        // Wait until delete_project_file_locked has removed the entry from the outer map.
        for _ in 0..100 {
            let removed = !state
                .inner
                .project_persist_locks
                .lock()
                .unwrap()
                .contains_key(&project_b.id);
            if removed {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(
            !state
                .inner
                .project_persist_locks
                .lock()
                .unwrap()
                .contains_key(&project_b.id),
            "deleted project ID must be removed from project_persist_locks"
        );

        drop(guard_b);
        save_handle.await.expect("save task joined");
        del_handle.await.expect("delete task joined");

        assert!(
            !state.project_file_path(&project_b.id).exists(),
            "in-flight save must not leave projects/<id>.json behind after delete"
        );
        assert!(lock_b.lock().await.deleted);

        // Case 2: A task that already obtained the per-project lock Arc before deletion
        // observes `deleted == true` and skips writing in persist_project_locked.
        {
            state
                .inner
                .project_persist_locks
                .lock()
                .unwrap()
                .insert(project_b.id.clone(), lock_b.clone());
        }
        let mut project_b_rev3 = project_b.clone();
        project_b_rev3.revision = 3;
        let project_b_rev3 = Arc::new(project_b_rev3);
        state.persist_project_locked(project_b_rev3).await;
        assert!(
            !state.project_file_path(&project_b.id).exists(),
            "persist_project_locked must not recreate a deleted project's JSON file"
        );
        state
            .inner
            .project_persist_locks
            .lock()
            .unwrap()
            .remove(&project_b.id);

        // Case 3: Deleting a project that was loaded on startup (no entry in map yet)
        // still removes projects/<id>.json cleanly.
        let project_d = Project::new_default(
            "startup-loaded-project",
            solaris_core_ir::AspectPreset::Vertical9x16,
        );
        let path_d = state.project_file_path(&project_d.id);
        save_project_atomic(&project_d, &path_d).expect("seed startup project");
        assert!(path_d.is_file());
        state.delete_project_file_locked(&project_d.id).await;
        assert!(!path_d.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn persist_project_locked_enforces_revision_monotonicity() {
        let dir =
            std::env::temp_dir().join(format!("solaris_persist_monotonic_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let mut project = Project::new_default(
            "rev-5-original",
            solaris_core_ir::AspectPreset::Vertical9x16,
        );
        project.revision = 5;
        state
            .persist_project_locked(Arc::new(project.clone()))
            .await;

        let path = state.project_file_path(&project.id);
        let loaded = load_project(&path).expect("load rev 5");
        assert_eq!(loaded.revision, 5);
        assert_eq!(loaded.name, "rev-5-original");

        // Older revision must not overwrite newer persisted revision on disk.
        let mut stale = project.clone();
        stale.revision = 3;
        stale.name = "stale-rev-3".to_string();
        state.persist_project_locked(Arc::new(stale)).await;

        let after_stale = load_project(&path).expect("load after stale");
        assert_eq!(after_stale.revision, 5);
        assert_eq!(after_stale.name, "rev-5-original");

        // Equal revision must also be skipped.
        let mut duplicate = project.clone();
        duplicate.revision = 5;
        duplicate.name = "dup-rev-5".to_string();
        state.persist_project_locked(Arc::new(duplicate)).await;

        let after_dup = load_project(&path).expect("load after dup");
        assert_eq!(after_dup.revision, 5);
        assert_eq!(after_dup.name, "rev-5-original");

        // Newer revision writes through and updates persisted state.
        let mut newer = project.clone();
        newer.revision = 6;
        newer.name = "fresh-rev-6".to_string();
        state.persist_project_locked(Arc::new(newer)).await;

        let after_newer = load_project(&path).expect("load after newer");
        assert_eq!(after_newer.revision, 6);
        assert_eq!(after_newer.name, "fresh-rev-6");

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    #[ignore = "benchmark: run with --ignored --nocapture"]
    async fn bench_concurrent_project_persistence() {
        let dir = std::env::temp_dir().join(format!("solaris_bench_persist_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let num_projects = 16usize;
        let rounds = 8usize;
        let base_projects: Vec<Project> = (0..num_projects)
            .map(|i| {
                Project::new_default(
                    format!("bench-project-{i}"),
                    solaris_core_ir::AspectPreset::Vertical9x16,
                )
            })
            .collect();

        // Warmup
        for p in &base_projects {
            state.persist_project_locked(Arc::new(p.clone())).await;
        }

        let start = std::time::Instant::now();
        let mut join_set = tokio::task::JoinSet::new();
        for mut project in base_projects {
            let st = state.clone();
            join_set.spawn(async move {
                for r in 1..=rounds {
                    project.revision = r as u64;
                    st.persist_project_locked(Arc::new(project.clone())).await;
                }
            });
        }
        while let Some(res) = join_set.join_next().await {
            res.expect("persist task panicked");
        }
        let elapsed = start.elapsed();
        let total_writes = num_projects * rounds;
        println!(
            "BENCH_CONCURRENT_PERSIST: projects={num_projects} rounds={rounds} total_writes={total_writes} wall_ms={:.2} throughput_writes_per_sec={:.1}",
            elapsed.as_secs_f64() * 1000.0,
            total_writes as f64 / elapsed.as_secs_f64()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn gfx_sandbox_accepts_large_payloads_and_eviction_bounds_memory() {
        let dir =
            std::env::temp_dir().join(format!("solaris_gfx_sandbox_evict_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        // A 20 MiB document (representing inlined brand fonts + GSAP) succeeds
        let payload_len = 20 * 1024 * 1024;
        let doc1 = format!("<!doctype html><!--1-->{}", "a".repeat(payload_len));
        let doc2 = format!("<!doctype html><!--2-->{}", "b".repeat(payload_len));
        let doc3 = format!("<!doctype html><!--3-->{}", "c".repeat(payload_len));
        let doc4 = format!("<!doctype html><!--4-->{}", "d".repeat(payload_len));

        let id1 = state
            .register_gfx_sandbox(doc1)
            .await
            .expect("20 MiB doc1 should succeed");
        let id2 = state
            .register_gfx_sandbox(doc2)
            .await
            .expect("20 MiB doc2 should succeed");
        let id3 = state
            .register_gfx_sandbox(doc3)
            .await
            .expect("20 MiB doc3 should succeed");
        let id4 = state
            .register_gfx_sandbox(doc4)
            .await
            .expect("20 MiB doc4 should succeed");

        // Total stored bytes must stay bounded by MAX_GFX_SANDBOX_TOTAL_BYTES (64 MiB),
        // evicting oldest entries (doc1) while keeping recent ones (doc4).
        let total_bytes: usize = state
            .inner
            .gfx_sandboxes
            .read()
            .await
            .iter()
            .map(|(_, h)| h.len())
            .sum();
        assert!(
            total_bytes <= MAX_GFX_SANDBOX_TOTAL_BYTES,
            "total sandbox bytes ({total_bytes}) must not exceed {MAX_GFX_SANDBOX_TOTAL_BYTES}"
        );
        assert!(
            state.get_gfx_sandbox(&id1).await.is_none(),
            "oldest large sandbox entry should be evicted"
        );
        assert!(state.get_gfx_sandbox(&id4).await.is_some());
        let _ = (id2, id3);

        // Exceeding MAX_GFX_SANDBOX_BYTES still returns 413 Payload Too Large
        let too_big = "x".repeat(MAX_GFX_SANDBOX_BYTES + 1);
        let err = state
            .register_gfx_sandbox(too_big)
            .await
            .expect_err("payload over MAX_GFX_SANDBOX_BYTES must fail");
        assert_eq!(err.0, StatusCode::PAYLOAD_TOO_LARGE);

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn delete_project_after_mutator_drops_projects_lock_does_not_resurrect_or_leak() {
        let dir = std::env::temp_dir().join(format!("solaris_delete_window_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let mut project = Project::new_default(
            "race-window-project",
            solaris_core_ir::AspectPreset::Vertical9x16,
        );
        project.revision = 1;
        let pid = project.id.clone();
        state
            .persist_project_locked(Arc::new(project.clone()))
            .await;
        state
            .inner
            .projects
            .write()
            .await
            .insert(pid.clone(), ProjectEngine::new(project.clone()));

        // Mutator acquires projects.write(), mutates, captures persist_lock while holding
        // projects.write(), then drops projects.write() before persisting.
        let (mutated_snapshot, persist_lock) = {
            let mut guard = state.inner.projects.write().await;
            let engine = guard.get_mut(&pid).expect("project exists");
            let event = engine
                .update_metadata(Some("renamed-before-delete".to_string()), None)
                .expect("update metadata");
            let snap = event.project_snapshot().expect("snapshot");
            let lock = state.project_persist_lock(&pid);
            (snap, lock)
        };

        // delete_project runs in the window after projects.write() was dropped and before
        // the mutator calls persist_project_with_lock.
        let status = crate::routes::projects::delete_project(
            axum::extract::State(state.clone()),
            axum::extract::Path(pid.clone()),
        )
        .await
        .expect("delete project succeeds");
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(!state.project_file_path(&pid).exists());

        // Now the in-flight mutator resumes and attempts to persist with its captured lock.
        state
            .persist_project_with_lock(persist_lock, mutated_snapshot)
            .await;
        assert!(
            !state.project_file_path(&pid).exists(),
            "persist_project_with_lock must not resurrect deleted project JSON"
        );
        assert!(
            !state
                .inner
                .project_persist_locks
                .lock()
                .unwrap()
                .contains_key(&pid),
            "project_persist_locks must not leak an entry for the deleted project"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn brand_font_cache_reuses_encoded_fonts_and_reloads_on_file_change() {
        use solaris_agent_runtime::SolarisBackend;

        let dir = std::env::temp_dir().join(format!("solaris_font_cache_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let font_dir = dir.join("brands_media").join("cached-brand");
        fs::create_dir_all(&font_dir).unwrap();
        let woff2_path = font_dir.join("DisplayBold.woff2");
        let otf_path = font_dir.join("BodySerif.otf");
        let oversized_path = font_dir.join("TooBig.ttf");
        fs::write(&woff2_path, b"woff2-v1-bytes").unwrap();
        fs::write(&otf_path, b"otf-v1-bytes").unwrap();
        fs::write(
            &oversized_path,
            vec![0u8; (MAX_BRAND_FONT_BYTES + 1) as usize],
        )
        .unwrap();

        let mut brand = BrandPlaybook::solaris_default();
        brand.id = "cached-brand".to_string();
        brand.default_lut = Some("brands_media/cached-brand/look.cube".to_string());
        brand.reference_media = vec![
            solaris_core_ir::BrandReferenceAsset {
                id: "f1".to_string(),
                name: "DisplayBold.woff2".to_string(),
                kind: BrandReferenceKind::Font,
                path: woff2_path.to_string_lossy().to_string(),
                notes: String::new(),
                added_at: Utc::now(),
                intelligence: solaris_core_ir::MediaIntelligenceManifest::default(),
            },
            solaris_core_ir::BrandReferenceAsset {
                id: "f2".to_string(),
                name: "BodySerif.otf".to_string(),
                kind: BrandReferenceKind::Font,
                path: otf_path.to_string_lossy().to_string(),
                notes: String::new(),
                added_at: Utc::now(),
                intelligence: solaris_core_ir::MediaIntelligenceManifest::default(),
            },
            solaris_core_ir::BrandReferenceAsset {
                id: "f3".to_string(),
                name: "TooBig.ttf".to_string(),
                kind: BrandReferenceKind::Font,
                path: oversized_path.to_string_lossy().to_string(),
                notes: String::new(),
                added_at: Utc::now(),
                intelligence: solaris_core_ir::MediaIntelligenceManifest::default(),
            },
        ];
        state
            .inner
            .brands
            .write()
            .await
            .insert(brand.id.clone(), brand.clone());

        // Fast metadata lookup must perform zero disk reads.
        let (meta_tokens, meta_lut) = state.load_brand_metadata("cached-brand").await;
        assert_eq!(meta_tokens.accent, brand.tokens.accent);
        assert_eq!(meta_lut, brand.default_lut);
        assert_eq!(state.brand_font_disk_loads(), 0);

        // Unknown brand falls back to default tokens and zero font reads.
        let (fallback_tokens, fallback_lut, fallback_fonts) =
            state.load_brand_render_context("nonexistent-brand").await;
        assert_eq!(fallback_tokens.font_display, "Sora");
        assert!(fallback_lut.is_none());
        assert!(fallback_fonts.is_empty());
        assert_eq!(state.brand_font_disk_loads(), 0);

        // First load populates the cache (reads the 2 valid fonts, skips >8 MiB font).
        let (_, _, first_fonts) = state.load_brand_render_context("cached-brand").await;
        assert_eq!(first_fonts.len(), 2);
        assert_eq!(first_fonts[0].family, "DisplayBold");
        assert_eq!(first_fonts[0].mime, "font/woff2");
        assert_eq!(
            first_fonts[0].data_base64,
            BASE64_STANDARD.encode(b"woff2-v1-bytes")
        );
        assert_eq!(first_fonts[1].family, "BodySerif");
        assert_eq!(first_fonts[1].mime, "font/otf");
        assert_eq!(state.brand_font_disk_loads(), 2);

        // Repeated calls through both load_brand_render_context and SolarisBackend::load_brand_fonts
        // must hit cache with zero additional disk reads.
        let (_, _, second_fonts) = state.load_brand_render_context("cached-brand").await;
        let third_fonts = state.load_brand_fonts("cached-brand").await.unwrap();
        assert_eq!(second_fonts.len(), first_fonts.len());
        assert_eq!(third_fonts.len(), first_fonts.len());
        for i in 0..first_fonts.len() {
            assert_eq!(second_fonts[i].family, first_fonts[i].family);
            assert_eq!(second_fonts[i].mime, first_fonts[i].mime);
            assert_eq!(second_fonts[i].data_base64, first_fonts[i].data_base64);
            assert_eq!(third_fonts[i].data_base64, first_fonts[i].data_base64);
        }
        assert_eq!(
            state.brand_font_disk_loads(),
            2,
            "warm cache hits must perform zero disk reads"
        );

        // Modifying a cached font file on disk invalidates the entry via length/mtime check.
        fs::write(&woff2_path, b"woff2-v2-updated-payload").unwrap();
        let reloaded = state.load_brand_fonts("cached-brand").await.unwrap();
        assert_eq!(
            reloaded[0].data_base64,
            BASE64_STANDARD.encode(b"woff2-v2-updated-payload")
        );
        assert_eq!(
            state.brand_font_disk_loads(),
            4,
            "modified font file must trigger a cache reload"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn brand_font_cache_enforces_lru_entry_and_byte_caps_and_generation_guard() {
        let make_entry = |id: &str, bytes: usize| CachedBrandFonts {
            brand_id: id.to_string(),
            font_refs: vec![(format!("{id}.ttf"), format!("/tmp/{id}.ttf"))],
            files: Vec::new(),
            approx_bytes: bytes,
        };

        // Entry-cap LRU eviction: max 2 entries, 1000 bytes.
        let mut cache = BrandFontCache::new(2, 1000);
        let gen0 = cache.generation();
        cache.insert(make_entry("a", 100), gen0);
        cache.insert(make_entry("b", 100), gen0);
        // Touch "a" so "b" becomes least recently used.
        cache.touch("a");
        cache.insert(make_entry("c", 100), gen0);
        assert_eq!(cache.len(), 2);
        assert!(
            cache.peek("a").is_some(),
            "recently touched 'a' must remain"
        );
        assert!(cache.peek("b").is_none(), "LRU 'b' must be evicted");
        assert!(cache.peek("c").is_some(), "new 'c' must be cached");

        // Byte-cap eviction: inserting 950 bytes must evict both "a" and "c".
        cache.insert(make_entry("d", 950), gen0);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.total_bytes(), 950);
        assert!(cache.peek("d").is_some());

        // Oversized entry (> max_bytes) must not be cached and must not evict existing entries.
        cache.insert(make_entry("huge", 1001), gen0);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.total_bytes(), 950);
        assert!(cache.peek("huge").is_none());

        // Generation guard: invalidation advances generation so stale in-flight insert is ignored.
        let stale_gen = cache.generation();
        cache.invalidate("d");
        assert!(cache.is_empty());
        assert_eq!(cache.total_bytes(), 0);
        cache.insert(make_entry("d", 100), stale_gen);
        assert!(
            cache.peek("d").is_none(),
            "stale generation insert after invalidation must be dropped"
        );
    }

    #[test]
    fn brand_lut_cache_enforces_lru_entry_and_byte_caps_and_generation_guard() {
        let make_entry = |id: &str, bytes: usize| CachedBrandLut {
            brand_id: id.to_string(),
            lut_path: format!("/tmp/{id}.cube"),
            resolved_path: PathBuf::from(format!("/tmp/{id}.cube")),
            len: bytes as u64,
            modified: None,
            json_bytes: Bytes::from_static(b"{}"),
            etag: format!("\"{id}\""),
            approx_bytes: bytes,
        };

        // Entry-cap LRU eviction: max 2 entries, 1000 bytes.
        let mut cache = BrandLutCache::new(2, 1000);
        let gen0 = cache.generation();
        cache.insert(make_entry("a", 100), gen0);
        cache.insert(make_entry("b", 100), gen0);
        // Touch "a" so "b" becomes least recently used.
        cache.touch("a");
        cache.insert(make_entry("c", 100), gen0);
        assert_eq!(cache.len(), 2);
        assert!(
            cache.peek("a").is_some(),
            "recently touched 'a' must remain"
        );
        assert!(cache.peek("b").is_none(), "LRU 'b' must be evicted");
        assert!(cache.peek("c").is_some(), "new 'c' must be cached");

        // Byte-cap eviction: inserting 950 bytes must evict both "a" and "c".
        cache.insert(make_entry("d", 950), gen0);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.total_bytes(), 950);
        assert!(cache.peek("d").is_some());

        // Oversized entry (> max_bytes) must not be cached and must not evict existing entries.
        cache.insert(make_entry("huge", 1001), gen0);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.total_bytes(), 950);
        assert!(cache.peek("huge").is_none());

        // Generation guard: invalidation advances generation so stale in-flight insert is ignored.
        let stale_gen = cache.generation();
        cache.invalidate("d");
        assert!(cache.is_empty());
        assert_eq!(cache.total_bytes(), 0);
        cache.insert(make_entry("d", 100), stale_gen);
        assert!(
            cache.peek("d").is_none(),
            "stale generation insert after invalidation must be dropped"
        );
    }

    #[tokio::test]
    async fn brand_lut_cache_reuses_serialized_payload_and_reloads_on_file_change() {
        let dir = std::env::temp_dir().join(format!("solaris_lut_cache_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let lut_dir = dir.join("brands_media").join("cached-lut-brand");
        fs::create_dir_all(&lut_dir).unwrap();
        let lut_path = lut_dir.join("look.cube");
        let cube_v1 = "\
TITLE \"Look V1\"
LUT_3D_SIZE 2
0.0 0.0 0.0
1.0 0.0 0.0
0.0 1.0 0.0
1.0 1.0 0.0
0.0 0.0 1.0
1.0 0.0 1.0
0.0 1.0 1.0
1.0 1.0 1.0
";
        fs::write(&lut_path, cube_v1).unwrap();
        let lut_path_str = lut_path.to_string_lossy().to_string();

        assert_eq!(state.brand_lut_disk_loads(), 0);

        // First load parses and caches.
        let (bytes1, etag1) = state
            .load_brand_lut_cached("cached-lut-brand", &lut_path_str)
            .await
            .expect("first lut load");
        assert_eq!(state.brand_lut_disk_loads(), 1);
        assert!(etag1.starts_with('"') && etag1.ends_with('"'));

        // Second load hits cache with zero disk reads and identical bytes/ETag.
        let (bytes2, etag2) = state
            .load_brand_lut_cached("cached-lut-brand", &lut_path_str)
            .await
            .expect("second lut load");
        assert_eq!(state.brand_lut_disk_loads(), 1);
        assert_eq!(bytes1, bytes2);
        assert_eq!(etag1, etag2);

        // Modifying the file on disk (different len + content) triggers reload and new ETag.
        let cube_v2 = "\
TITLE \"Look V2 Updated\"
LUT_3D_SIZE 2
0.1 0.0 0.0
1.0 0.0 0.0
0.0 1.0 0.0
1.0 1.0 0.0
0.0 0.0 1.0
1.0 0.0 1.0
0.0 1.0 1.0
1.0 1.0 0.9
";
        fs::write(&lut_path, cube_v2).unwrap();
        let (bytes3, etag3) = state
            .load_brand_lut_cached("cached-lut-brand", &lut_path_str)
            .await
            .expect("reloaded lut");
        assert_eq!(
            state.brand_lut_disk_loads(),
            2,
            "modified .cube file must trigger a cache reload"
        );
        assert_ne!(etag1, etag3);
        assert_ne!(bytes1, bytes3);
        let parsed: solaris_media_engine::ParsedCubeLut =
            serde_json::from_slice(&bytes3).expect("valid ParsedCubeLut JSON");
        assert_eq!(parsed.title.as_deref(), Some("Look V2 Updated"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_concurrency_limit_clamps_and_applies_defaults() {
        assert_eq!(parse_concurrency_limit(None, 4, 16), 4);
        assert_eq!(parse_concurrency_limit(Some(""), 4, 16), 4);
        assert_eq!(parse_concurrency_limit(Some("0"), 4, 16), 4);
        assert_eq!(parse_concurrency_limit(Some("-2"), 4, 16), 4);
        assert_eq!(parse_concurrency_limit(Some("abc"), 4, 16), 4);
        assert_eq!(parse_concurrency_limit(Some(" 3 "), 4, 16), 3);
        assert_eq!(parse_concurrency_limit(Some("99"), 4, 16), 16);
        assert_eq!(parse_concurrency_limit(Some("99"), 2, 8), 8);
    }

    #[test]
    fn app_state_initializes_separate_analysis_and_proxy_semaphores() {
        let dir = std::env::temp_dir().join(format!("solaris_sem_init_{}", Uuid::new_v4()));
        let state = AppState::initialize_with_test_overrides(
            &ServerConfig {
                workspace_dir: dir.clone(),
                ..ServerConfig::default()
            },
            MediaToolchain::with_paths(None, None),
            3,
            1,
        )
        .expect("init state");

        assert_eq!(state.inner.analysis_semaphore.available_permits(), 3);
        assert_eq!(state.inner.proxy_semaphore.available_permits(), 1);
        assert!(!Arc::ptr_eq(
            &state.inner.analysis_semaphore,
            &state.inner.proxy_semaphore
        ));
        assert!(!Arc::ptr_eq(
            &state.inner.analysis_semaphore,
            &state.inner.export_semaphore
        ));
        assert!(!Arc::ptr_eq(
            &state.inner.proxy_semaphore,
            &state.inner.export_semaphore
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn ephemeral_auth_tokens_verify_expire_evict_and_revoke_by_digest() {
        let dir = std::env::temp_dir().join(format!("solaris_auth_digest_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        // 1. Valid, invalid, and empty token checks across all three maps
        let session_a = state.issue_session_id().await;
        let session_b = state.issue_session_id().await;
        let ticket_a = state.issue_media_ticket(Some(session_a.clone())).await;
        let ticket_b = state.issue_media_ticket(Some(session_b.clone())).await;
        let ticket_anon = state.issue_media_ticket(None).await;
        let (gfx_a, _) = state
            .issue_gfx_sandbox_token("sb-1", Some(session_a.clone()))
            .await;
        let (gfx_b, _) = state
            .issue_gfx_sandbox_token("sb-1", Some(session_b.clone()))
            .await;
        let (gfx_anon, _) = state.issue_gfx_sandbox_token("sb-2", None).await;

        assert!(state.verify_session_id(&session_a).await);
        assert!(state.verify_session_id(&session_b).await);
        assert!(!state.verify_session_id("invalid-session").await);
        assert!(!state.verify_session_id("").await);

        assert!(state.verify_media_ticket(&ticket_a).await);
        assert!(state.verify_media_ticket(&ticket_b).await);
        assert!(state.verify_media_ticket(&ticket_anon).await);
        assert!(!state.verify_media_ticket("invalid-ticket").await);
        assert!(!state.verify_media_ticket("").await);

        assert!(state.verify_gfx_sandbox_token("sb-1", &gfx_a).await);
        assert!(state.verify_gfx_sandbox_token("sb-1", &gfx_b).await);
        assert!(state.verify_gfx_sandbox_token("sb-2", &gfx_anon).await);
        // Wrong sandbox_id and empty inputs must fail
        assert!(!state.verify_gfx_sandbox_token("sb-2", &gfx_a).await);
        assert!(!state.verify_gfx_sandbox_token("", &gfx_a).await);
        assert!(!state.verify_gfx_sandbox_token("sb-1", "").await);
        assert!(!state.verify_gfx_sandbox_token("sb-1", "invalid-gfx").await);

        // Verify keys are stored as 32-byte HMAC digests
        assert!(
            state
                .inner
                .sessions
                .read()
                .await
                .contains_key(&token_digest(&session_a))
        );
        assert!(
            state
                .inner
                .media_tickets
                .read()
                .await
                .contains_key(&token_digest(&ticket_a))
        );
        assert!(
            state
                .inner
                .gfx_sandbox_tokens
                .read()
                .await
                .contains_key(&token_digest(&gfx_a))
        );

        // 2. Expired entries must fail verification across all three maps
        let expired_time = Utc::now() - Duration::seconds(10);
        let expired_session = "expired-session-token";
        state
            .inner
            .sessions
            .write()
            .await
            .insert(token_digest(expired_session), expired_time);
        assert!(!state.verify_session_id(expired_session).await);

        let expired_ticket = "expired-media-ticket";
        state.inner.media_tickets.write().await.insert(
            token_digest(expired_ticket),
            MediaTicketEntry {
                expires_at: expired_time,
                session_id_digest: None,
            },
        );
        assert!(!state.verify_media_ticket(expired_ticket).await);

        let expired_gfx = "expired-gfx-token";
        state.inner.gfx_sandbox_tokens.write().await.insert(
            token_digest(expired_gfx),
            GfxSandboxTokenEntry {
                sandbox_id: "sb-1".to_string(),
                expires_at: expired_time,
                session_id_digest: None,
            },
        );
        assert!(!state.verify_gfx_sandbox_token("sb-1", expired_gfx).await);

        // 3. Revocation removes session_a and its associated tickets/GFX tokens only
        state.revoke_session_id("").await; // empty candidate is a no-op
        assert!(state.verify_session_id(&session_a).await);

        state.revoke_session_id(&session_a).await;
        assert!(!state.verify_session_id(&session_a).await);
        assert!(!state.verify_media_ticket(&ticket_a).await);
        assert!(!state.verify_gfx_sandbox_token("sb-1", &gfx_a).await);

        // Unrelated session_b and unassociated tokens remain valid
        assert!(state.verify_session_id(&session_b).await);
        assert!(state.verify_media_ticket(&ticket_b).await);
        assert!(state.verify_media_ticket(&ticket_anon).await);
        assert!(state.verify_gfx_sandbox_token("sb-1", &gfx_b).await);
        assert!(state.verify_gfx_sandbox_token("sb-2", &gfx_anon).await);

        // 4. Capacity eviction keeps oldest-entry eviction working for all three maps
        let oldest_session = "oldest-session-for-eviction";
        {
            let mut guard = state.inner.sessions.write().await;
            guard.clear();
            guard.insert(
                token_digest(oldest_session),
                Utc::now() + Duration::seconds(5),
            );
        }
        for _ in 0..MAX_EPHEMERAL_TOKENS {
            let _ = state.issue_session_id().await;
        }
        assert_eq!(
            state.inner.sessions.read().await.len(),
            MAX_EPHEMERAL_TOKENS
        );
        assert!(!state.verify_session_id(oldest_session).await);

        let oldest_ticket = "oldest-ticket-for-eviction";
        {
            let mut guard = state.inner.media_tickets.write().await;
            guard.clear();
            guard.insert(
                token_digest(oldest_ticket),
                MediaTicketEntry {
                    expires_at: Utc::now() + Duration::seconds(5),
                    session_id_digest: None,
                },
            );
        }
        for _ in 0..MAX_EPHEMERAL_TOKENS {
            let _ = state.issue_media_ticket(None).await;
        }
        assert_eq!(
            state.inner.media_tickets.read().await.len(),
            MAX_EPHEMERAL_TOKENS
        );
        assert!(!state.verify_media_ticket(oldest_ticket).await);

        let oldest_gfx = "oldest-gfx-for-eviction";
        {
            let mut guard = state.inner.gfx_sandbox_tokens.write().await;
            guard.clear();
            guard.insert(
                token_digest(oldest_gfx),
                GfxSandboxTokenEntry {
                    sandbox_id: "sb-evict".to_string(),
                    expires_at: Utc::now() + Duration::seconds(5),
                    session_id_digest: None,
                },
            );
        }
        for _ in 0..MAX_GFX_SANDBOX_TOKENS {
            let _ = state.issue_gfx_sandbox_token("sb-evict", None).await;
        }
        assert_eq!(
            state.inner.gfx_sandbox_tokens.read().await.len(),
            MAX_GFX_SANDBOX_TOKENS
        );
        assert!(!state.verify_gfx_sandbox_token("sb-evict", oldest_gfx).await);

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn project_event_sequencer_delivers_reversed_completions_in_commit_order() {
        let dir = std::env::temp_dir().join(format!("solaris_seq_order_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let mut rx = state.inner.events_tx.subscribe();
        let pid = "proj-order".to_string();

        // Simulate two writers acquiring tickets under projects.write().await in commit order
        let ticket0 = state.reserve_project_emit(&pid);
        let ticket1 = state.reserve_project_emit(&pid);

        let ev0 = EngineEvent::TrackLockChanged {
            project_id: pid.clone(),
            track_id: "v1".to_string(),
            holder_agent_id: Some("agent-a".to_string()),
            role: Some(solaris_core_ir::AgentRole::Razor),
        };
        let ev1 = EngineEvent::TrackLockChanged {
            project_id: pid.clone(),
            track_id: "v1".to_string(),
            holder_agent_id: None,
            role: None,
        };

        // Writer 2 completes serialization BEFORE Writer 1
        ticket1.emit(ev1.clone());
        assert!(
            matches!(rx.try_recv(), Err(broadcast::error::TryRecvError::Empty)),
            "later ticket must wait until earlier ticket completes"
        );

        // Writer 1 completes serialization; both frames drain in strict commit order
        ticket0.emit(ev0.clone());

        let first = rx
            .try_recv()
            .expect("first frame should drain immediately")
            .decode_envelope()
            .expect("decode first");
        let second = rx
            .try_recv()
            .expect("second frame should drain immediately")
            .decode_envelope()
            .expect("decode second");

        assert_eq!(first.payload, ev0);
        assert_eq!(second.payload, ev1);
        assert!(
            first.timestamp <= second.timestamp,
            "timestamps must remain monotonic in commit order"
        );
        assert!(matches!(
            rx.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn dropped_project_emit_ticket_unblocks_subsequent_events() {
        let dir = std::env::temp_dir().join(format!("solaris_seq_drop_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let mut rx = state.inner.events_tx.subscribe();
        let pid = "proj-drop".to_string();

        let ticket0 = state.reserve_project_emit(&pid);
        let ticket1 = state.reserve_project_emit(&pid);
        let ticket2 = state.reserve_project_emit(&pid);

        let ev1 = EngineEvent::TrackLockChanged {
            project_id: pid.clone(),
            track_id: "v1".to_string(),
            holder_agent_id: Some("agent-1".to_string()),
            role: Some(solaris_core_ir::AgentRole::Razor),
        };
        let ev2 = EngineEvent::TrackLockChanged {
            project_id: pid.clone(),
            track_id: "v2".to_string(),
            holder_agent_id: Some("agent-2".to_string()),
            role: Some(solaris_core_ir::AgentRole::Mix),
        };

        // Ticket 1 emits while Ticket 0 is still outstanding
        ticket1.emit(ev1.clone());
        assert!(matches!(
            rx.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));

        // Dropping Ticket 0 without emitting must mark it None and drain Ticket 1
        drop(ticket0);
        let received1 = rx
            .try_recv()
            .expect("dropping abandoned ticket must unblock ticket 1")
            .decode_envelope()
            .expect("decode ev1");
        assert_eq!(received1.payload, ev1);

        // Subsequent Ticket 2 publishes immediately without stalling
        ticket2.emit(ev2.clone());
        let received2 = rx
            .try_recv()
            .expect("ticket 2 should publish immediately")
            .decode_envelope()
            .expect("decode ev2");
        assert_eq!(received2.payload, ev2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn delete_project_file_locked_cleans_up_event_sequencer() {
        let dir = std::env::temp_dir().join(format!("solaris_seq_cleanup_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let pid = "proj-cleanup".to_string();
        let ticket = state.reserve_project_emit(&pid);
        ticket.emit(EngineEvent::TrackLockChanged {
            project_id: pid.clone(),
            track_id: "v1".to_string(),
            holder_agent_id: None,
            role: None,
        });

        assert!(
            state
                .inner
                .project_event_sequencers
                .lock()
                .unwrap()
                .contains_key(&pid),
            "sequencer entry should exist after reserving a ticket"
        );

        state.delete_project_file_locked(&pid).await;

        assert!(
            !state
                .inner
                .project_event_sequencers
                .lock()
                .unwrap()
                .contains_key(&pid),
            "delete_project_file_locked must remove the project event sequencer entry"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn benchmark_off_lock_ws_serialization_eliminates_read_lock_stall() {
        let dir = std::env::temp_dir().join(format!("solaris_ws_lock_bench_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let mut project = Project::new_default(
            "Large ProjectReset Contention Benchmark",
            solaris_core_ir::AspectPreset::Landscape16x9,
        );
        for i in 0..8 {
            let mut intel = solaris_core_ir::MediaIntelligenceManifest {
                analyzed: true,
                duration_sec: 180.0,
                width: Some(1920),
                height: Some(1080),
                fps: Some(30.0),
                has_audio: true,
                ..Default::default()
            };
            intel.waveform_peaks = vec![0.42; 8000];
            intel.transcript = (0..800)
                .map(|w| solaris_core_ir::TranscriptWord {
                    word: format!("utterance_{i}_{w}"),
                    start_sec: w as f64 * 0.15,
                    end_sec: (w + 1) as f64 * 0.15,
                })
                .collect();
            project.media_pool.push(solaris_core_ir::MediaAsset {
                id: format!("media-{i}"),
                name: format!("clip_{i}.mp4"),
                kind: solaris_core_ir::MediaKind::Video,
                role_hint: "a_roll".to_string(),
                path: format!("/tmp/clip_{i}.mp4"),
                added_at: Utc::now(),
                intelligence: intel.into(),
            });
        }
        let pid = project.id.clone();
        {
            let mut guard = state.inner.projects.write().await;
            guard.insert(pid.clone(), ProjectEngine::new(project));
        }

        let mut rx = state.inner.events_tx.subscribe();
        let iterations = 5usize;

        // BEFORE (baseline): emitting ProjectReset while holding projects.write().await
        let mut before_waits = Vec::with_capacity(iterations);
        for iter in 0..iterations {
            let reader_ready = Arc::new(tokio::sync::Notify::new());
            let writer_entered = Arc::new(tokio::sync::Notify::new());

            let state_r = state.clone();
            let reader_ready_r = reader_ready.clone();
            let writer_entered_r = writer_entered.clone();
            let reader = tokio::spawn(async move {
                writer_entered_r.notified().await;
                reader_ready_r.notify_one();
                let start = std::time::Instant::now();
                let _read_guard = state_r.inner.projects.read().await;
                start.elapsed()
            });

            {
                let mut guard = state.inner.projects.write().await;
                let engine = guard.get_mut(&pid).expect("project exists");
                let event = engine
                    .update_metadata(Some(format!("Before {iter}")), None)
                    .expect("update metadata");
                writer_entered.notify_one();
                reader_ready.notified().await;
                state.emit(event);
            }

            let wait = reader.await.expect("reader task");
            before_waits.push(wait);
            let _ = rx.recv().await.expect("baseline event received");
        }

        // AFTER (off-lock): reserve ticket under projects.write().await, drop guard, then emit
        let mut after_waits = Vec::with_capacity(iterations);
        for iter in 0..iterations {
            let reader_ready = Arc::new(tokio::sync::Notify::new());
            let writer_entered = Arc::new(tokio::sync::Notify::new());

            let state_r = state.clone();
            let reader_ready_r = reader_ready.clone();
            let writer_entered_r = writer_entered.clone();
            let reader = tokio::spawn(async move {
                writer_entered_r.notified().await;
                reader_ready_r.notify_one();
                let start = std::time::Instant::now();
                let _read_guard = state_r.inner.projects.read().await;
                start.elapsed()
            });

            let (event, ticket) = {
                let mut guard = state.inner.projects.write().await;
                let engine = guard.get_mut(&pid).expect("project exists");
                let event = engine
                    .update_metadata(Some(format!("After {iter}")), None)
                    .expect("update metadata");
                let ticket = state.reserve_project_emit(&pid);
                writer_entered.notify_one();
                reader_ready.notified().await;
                (event, ticket)
            };
            // Serialization runs off-lock while the concurrent reader acquires projects.read().await
            ticket.emit(event);

            let wait = reader.await.expect("reader task");
            after_waits.push(wait);
            let received = rx.recv().await.expect("off-lock event received");
            assert!(received.matches_project(Some(&pid)));
        }

        before_waits.sort();
        after_waits.sort();
        let before_median = before_waits[iterations / 2];
        let after_median = after_waits[iterations / 2];

        eprintln!(
            "[ws-lock-bench] ProjectReset read-lock wait median: before(on-lock)={:?}, after(off-lock)={:?}",
            before_median, after_median
        );

        assert!(
            after_median < before_median,
            "off-lock serialization must reduce projects.read().await wait latency (before={before_median:?}, after={after_median:?})"
        );
        assert_eq!(
            state.ws_json_serializations(),
            (iterations * 2) as u64,
            "each broadcast with a connected subscriber should serialize once"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
