use std::collections::HashSet;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use ring::{digest, hmac};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio_util::io::ReaderStream;
use uuid::Uuid;

use crate::error::MediaError;
use crate::storage::{AssetStorage, LocalFsStorage};

const DEFAULT_S3_CACHE_MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024; // 4 GiB
const MULTIPART_THRESHOLD_BYTES: u64 = 100 * 1024 * 1024; // 100 MiB
const MULTIPART_PART_SIZE_BYTES: usize = 16 * 1024 * 1024; // 16 MiB
const DEFAULT_MULTIPART_CONCURRENCY: usize = 4;
const MIN_MULTIPART_CONCURRENCY: usize = 1;
const MAX_MULTIPART_CONCURRENCY: usize = 16;
const MAX_MULTIPART_PARTS: u64 = 10_000;

fn shared_s3_runtime() -> Result<&'static tokio::runtime::Runtime, MediaError> {
    static RT: LazyLock<Result<tokio::runtime::Runtime, String>> = LazyLock::new(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("solaris-s3-io")
            .enable_all()
            .build()
            .map_err(|e| e.to_string())
    });
    match &*RT {
        Ok(rt) => Ok(rt),
        Err(e) => Err(MediaError::StorageError(format!(
            "S3 worker runtime init failed: {e}"
        ))),
    }
}

#[derive(Clone)]
pub struct S3StorageConfig {
    pub bucket: String,
    pub region: String,
    pub endpoint: Option<String>,
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: Option<String>,
    pub key_prefix: String,
    pub force_path_style: bool,
    pub timeout_secs: u64,
    pub multipart_concurrency: usize,
}

impl fmt::Debug for S3StorageConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("S3StorageConfig")
            .field("bucket", &self.bucket)
            .field("region", &self.region)
            .field("endpoint", &self.endpoint)
            .field("access_key_id", &self.access_key_id)
            .field("secret_access_key", &"[REDACTED]")
            .field(
                "session_token",
                &self.session_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("key_prefix", &self.key_prefix)
            .field("force_path_style", &self.force_path_style)
            .field("timeout_secs", &self.timeout_secs)
            .field("multipart_concurrency", &self.multipart_concurrency)
            .finish()
    }
}

fn should_disable_s3_backend(backend_env: &str, has_bucket: bool) -> bool {
    matches!(backend_env, "local" | "local_fs") || (backend_env != "s3" && !has_bucket)
}

impl S3StorageConfig {
    pub fn from_env() -> Result<Option<Self>, MediaError> {
        let backend_env = std::env::var("SOLARIS_STORAGE_BACKEND")
            .ok()
            .map(|v| v.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let bucket_env = std::env::var("SOLARIS_S3_BUCKET")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());

        if should_disable_s3_backend(&backend_env, bucket_env.is_some()) {
            return Ok(None);
        }

        let bucket = bucket_env.ok_or_else(|| {
            MediaError::StorageError("SOLARIS_S3_BUCKET is required for S3 storage".to_string())
        })?;
        let access_key_id = std::env::var("SOLARIS_S3_ACCESS_KEY_ID")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                MediaError::StorageError(
                    "SOLARIS_S3_ACCESS_KEY_ID is required for S3 storage".to_string(),
                )
            })?;
        let secret_access_key = std::env::var("SOLARIS_S3_SECRET_ACCESS_KEY")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                MediaError::StorageError(
                    "SOLARIS_S3_SECRET_ACCESS_KEY is required for S3 storage".to_string(),
                )
            })?;
        let session_token = std::env::var("SOLARIS_S3_SESSION_TOKEN")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let endpoint = std::env::var("SOLARIS_S3_ENDPOINT")
            .ok()
            .map(|v| v.trim().trim_end_matches('/').to_string())
            .filter(|v| !v.is_empty());
        let region = std::env::var("SOLARIS_S3_REGION")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| {
                if endpoint.is_some() {
                    "auto".to_string()
                } else {
                    "us-east-1".to_string()
                }
            });
        let key_prefix = std::env::var("SOLARIS_S3_PREFIX")
            .ok()
            .map(|v| v.trim().trim_matches('/').to_string())
            .unwrap_or_default();
        let force_path_style = parse_force_path_style(
            std::env::var("SOLARIS_S3_FORCE_PATH_STYLE").ok().as_deref(),
            endpoint.is_some(),
        );
        let timeout_secs = std::env::var("SOLARIS_S3_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(300);
        let multipart_concurrency = parse_multipart_concurrency(
            std::env::var("SOLARIS_S3_MULTIPART_CONCURRENCY")
                .ok()
                .as_deref(),
        );

        Ok(Some(Self {
            bucket,
            region,
            endpoint,
            access_key_id,
            secret_access_key,
            session_token,
            key_prefix,
            force_path_style,
            timeout_secs,
            multipart_concurrency,
        }))
    }
}

fn parse_multipart_concurrency(raw: Option<&str>) -> usize {
    raw.and_then(|v| v.trim().parse::<usize>().ok())
        .map(|v| v.clamp(MIN_MULTIPART_CONCURRENCY, MAX_MULTIPART_CONCURRENCY))
        .unwrap_or(DEFAULT_MULTIPART_CONCURRENCY)
}

fn parse_force_path_style(raw: Option<&str>, has_endpoint: bool) -> bool {
    raw.map(str::trim)
        .filter(|v| !v.is_empty())
        .map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(has_endpoint)
}

fn configured_cache_max_bytes() -> u64 {
    std::env::var("SOLARIS_S3_CACHE_MAX_BYTES")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(DEFAULT_S3_CACHE_MAX_BYTES)
}

#[cfg(test)]
type EvictionHookCallback = Arc<dyn Fn() + Send + Sync>;

#[cfg(test)]
#[derive(Clone, Default)]
struct EvictionTestHook(Arc<std::sync::Mutex<Option<EvictionHookCallback>>>);

#[cfg(test)]
impl fmt::Debug for EvictionTestHook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EvictionTestHook(..)")
    }
}

#[derive(Debug, Clone)]
pub struct S3Storage {
    config: S3StorageConfig,
    local_cache: LocalFsStorage,
    http_client: Arc<reqwest::Client>,
    eviction_running: Arc<AtomicBool>,
    eviction_dirty: Arc<AtomicBool>,
    cache_bytes: Arc<AtomicU64>,
    cache_bytes_initialized: Arc<AtomicBool>,
    #[cfg(test)]
    cache_max_bytes_override: Option<u64>,
    #[cfg(test)]
    eviction_before_scan_hook: EvictionTestHook,
}

impl S3Storage {
    pub fn new(
        mut config: S3StorageConfig,
        cache_root: impl Into<PathBuf>,
        allow_external_reads: bool,
    ) -> Self {
        config.session_token = config
            .session_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let http_client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_secs(120))
            .timeout(Duration::from_secs(config.timeout_secs.max(1)))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            config,
            local_cache: LocalFsStorage::new(cache_root, allow_external_reads),
            http_client: Arc::new(http_client),
            eviction_running: Arc::new(AtomicBool::new(false)),
            eviction_dirty: Arc::new(AtomicBool::new(false)),
            cache_bytes: Arc::new(AtomicU64::new(0)),
            cache_bytes_initialized: Arc::new(AtomicBool::new(false)),
            #[cfg(test)]
            cache_max_bytes_override: None,
            #[cfg(test)]
            eviction_before_scan_hook: EvictionTestHook::default(),
        }
    }

    #[cfg(test)]
    fn with_cache_max_bytes_for_test(mut self, max_bytes: u64) -> Self {
        self.cache_max_bytes_override = Some(max_bytes);
        self
    }

    #[cfg(test)]
    fn set_eviction_before_scan_hook(&self, hook: Option<EvictionHookCallback>) {
        *self.eviction_before_scan_hook.0.lock().unwrap() = hook;
    }

    fn effective_cache_max_bytes(&self) -> u64 {
        #[cfg(test)]
        if let Some(override_bytes) = self.cache_max_bytes_override {
            return override_bytes;
        }
        configured_cache_max_bytes()
    }

    fn record_cache_write(&self, bytes: u64) {
        if bytes == 0 {
            return;
        }
        let _ = self
            .cache_bytes
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |cur| {
                Some(cur.saturating_add(bytes))
            });
    }

    fn record_cache_removal(&self, bytes: u64) {
        if bytes == 0 {
            return;
        }
        let _ = self
            .cache_bytes
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |cur| {
                Some(cur.saturating_sub(bytes))
            });
    }

    pub fn config(&self) -> &S3StorageConfig {
        &self.config
    }

    fn normalize_relative_key(raw: &str) -> Result<String, MediaError> {
        let rel = Path::new(raw);
        if rel.is_absolute() {
            return Err(MediaError::StorageError(
                "S3 storage key must not be absolute".to_string(),
            ));
        }
        let mut parts = Vec::new();
        for comp in rel.components() {
            match comp {
                Component::Normal(seg) => {
                    let s = seg.to_str().ok_or_else(|| {
                        MediaError::StorageError("non-UTF8 storage key segment".to_string())
                    })?;
                    if !s.is_empty() {
                        parts.push(s.to_string());
                    }
                }
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(MediaError::StorageError(
                        "S3 storage key must not contain '..' or root prefixes".to_string(),
                    ));
                }
            }
        }
        if parts.is_empty() {
            return Err(MediaError::StorageError(
                "S3 storage key must not be empty".to_string(),
            ));
        }
        Ok(parts.join("/"))
    }

    fn object_key(&self, relative_key: &str) -> Result<String, MediaError> {
        let clean = Self::normalize_relative_key(relative_key)?;
        let prefix = self.config.key_prefix.trim_matches('/');
        if prefix.is_empty() {
            Ok(clean)
        } else {
            Ok(format!("{prefix}/{clean}"))
        }
    }

    /// Namespaces cached S3 objects by full object key so keys with/without `key_prefix`
    /// never alias each other in the local cache directory.
    fn cache_relative_key(&self, full_key: &str) -> String {
        format!(".s3-cache/{full_key}")
    }

    fn invalidate_cached_object(&self, full_key: &str) {
        let cached_path = self
            .local_cache
            .workspace_root()
            .join(self.cache_relative_key(full_key));
        let cached_len = std::fs::metadata(&cached_path)
            .map(|m| m.len())
            .unwrap_or(0);
        match std::fs::remove_file(&cached_path) {
            Ok(()) => {
                self.record_cache_removal(cached_len);
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                tracing::warn!(
                    path = %cached_path.display(),
                    error = %err,
                    "failed to invalidate cached S3 object after upload"
                );
            }
        }
    }

    fn run_coalesced_eviction(&self, evict_fn: impl Fn()) {
        self.eviction_dirty.store(true, Ordering::SeqCst);
        loop {
            if self
                .eviction_running
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                return;
            }

            struct EvictionRunningGuard<'a>(&'a AtomicBool);
            impl Drop for EvictionRunningGuard<'_> {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::SeqCst);
                }
            }
            let guard = EvictionRunningGuard(&self.eviction_running);

            while self.eviction_dirty.swap(false, Ordering::SeqCst) {
                evict_fn();
            }

            drop(guard);

            if !self.eviction_dirty.load(Ordering::SeqCst) {
                return;
            }
        }
    }

    fn needs_cache_eviction_scan(&self) -> bool {
        !self.cache_bytes_initialized.load(Ordering::Acquire)
            || self.cache_bytes.load(Ordering::Acquire) > self.effective_cache_max_bytes()
    }

    fn evict_s3_cache_if_needed(&self) {
        self.run_coalesced_eviction(|| {
            if !self.needs_cache_eviction_scan() {
                return;
            }
            if let Ok(root) = self.local_cache.canonical_root() {
                let cache_dir = root.join(".s3-cache");
                let max_bytes = self.effective_cache_max_bytes();
                let pre_scan = self.cache_bytes.load(Ordering::SeqCst);
                #[cfg(test)]
                if let Some(hook) = self.eviction_before_scan_hook.0.lock().unwrap().clone() {
                    hook();
                }
                let actual_bytes = evict_cache_dir_lru(&cache_dir, max_bytes);
                let _ =
                    self.cache_bytes
                        .try_update(Ordering::SeqCst, Ordering::SeqCst, |current| {
                            if current >= pre_scan {
                                Some(actual_bytes.saturating_add(current - pre_scan))
                            } else {
                                Some(actual_bytes.saturating_sub(pre_scan - current))
                            }
                        });
                self.cache_bytes_initialized.store(true, Ordering::Release);
            }
        });
    }

    fn schedule_evict_s3_cache_if_needed(&self) {
        if !self.needs_cache_eviction_scan() {
            return;
        }
        // Store dirty before checking running (Dekker ordering with run_coalesced_eviction)
        // so an active background worker always picks up the trailing pass without spawning
        // redundant blocking tasks.
        self.eviction_dirty.store(true, Ordering::SeqCst);
        if self.eviction_running.load(Ordering::SeqCst) {
            return;
        }
        let storage = self.clone();
        if let Ok(rt) = shared_s3_runtime() {
            rt.spawn_blocking(move || {
                storage.evict_s3_cache_if_needed();
            });
        } else {
            storage.evict_s3_cache_if_needed();
        }
    }

    fn parse_s3_uri(&self, uri: &str) -> Result<(String, String), MediaError> {
        let rest = uri
            .strip_prefix("s3://")
            .ok_or_else(|| MediaError::StorageError(format!("invalid s3 uri '{uri}'")))?;
        let (bucket, raw_key) = rest.split_once('/').ok_or_else(|| {
            MediaError::StorageError(format!("invalid s3 uri '{uri}': missing object key"))
        })?;
        if bucket != self.config.bucket {
            return Err(MediaError::StorageError(format!(
                "s3 bucket mismatch: expected '{}', got '{bucket}'",
                self.config.bucket
            )));
        }
        let clean_key = Self::normalize_relative_key(raw_key)?;
        Ok((bucket.to_string(), clean_key))
    }

    fn build_object_url(&self, full_key: &str) -> Result<(String, String, String), MediaError> {
        let encoded_key = encode_s3_path(full_key);
        let encoded_bucket = encode_uri_component(&self.config.bucket);
        let (scheme, authority, canonical_uri) = if let Some(endpoint) = &self.config.endpoint {
            let trimmed = endpoint.trim_end_matches('/');
            let (scheme, rest) = trimmed.split_once("://").unwrap_or(("https", trimmed));
            let host_only = rest.split('/').next().unwrap_or(rest);
            let raw_base = rest
                .find('/')
                .map(|idx| rest[idx..].trim_matches('/'))
                .unwrap_or("");
            let encoded_base = if raw_base.is_empty() {
                String::new()
            } else {
                format!("/{}", encode_s3_path(raw_base))
            };
            if self.config.force_path_style {
                (
                    scheme.to_string(),
                    host_only.to_string(),
                    format!("{encoded_base}/{encoded_bucket}/{encoded_key}"),
                )
            } else {
                (
                    scheme.to_string(),
                    format!("{}.{host_only}", self.config.bucket),
                    format!("{encoded_base}/{encoded_key}"),
                )
            }
        } else if self.config.force_path_style {
            let host = format!("s3.{}.amazonaws.com", self.config.region);
            (
                "https".to_string(),
                host,
                format!("/{encoded_bucket}/{encoded_key}"),
            )
        } else {
            let host = format!(
                "{}.s3.{}.amazonaws.com",
                self.config.bucket, self.config.region
            );
            ("https".to_string(), host, format!("/{encoded_key}"))
        };

        let url = format!("{scheme}://{authority}{canonical_uri}");
        Ok((url, authority, canonical_uri))
    }

    fn put_bytes_sync(&self, full_key: &str, bytes: Vec<u8>) -> Result<(), MediaError> {
        let (url, host, canonical_uri) = self.build_object_url(full_key)?;
        let config = self.config.clone();
        let client = self.http_client.clone();
        run_blocking_http(move || async move {
            let now = Utc::now();
            let signed = sign_s3_request(&config, "PUT", &host, &canonical_uri, &bytes, now);
            let req = attach_signed_headers(client.put(&url), &config, &host, &signed);
            let resp = req
                .body(bytes)
                .send()
                .await
                .map_err(|e| MediaError::StorageError(format!("S3 PUT failed: {e}")))?;

            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                return Err(MediaError::StorageError(format!(
                    "S3 PUT returned HTTP {status}: {body}"
                )));
            }
            Ok(())
        })
    }

    fn put_file_stream_sync(&self, full_key: &str, local_path: PathBuf) -> Result<(), MediaError> {
        let (url, host, canonical_uri) = self.build_object_url(full_key)?;
        let config = self.config.clone();
        let client = self.http_client.clone();
        run_blocking_http(move || async move {
            let meta = tokio::fs::metadata(&local_path).await?;
            let file_len = meta.len();
            if file_len > MULTIPART_THRESHOLD_BYTES {
                return put_file_multipart_async(
                    &client,
                    &config,
                    &url,
                    &host,
                    &canonical_uri,
                    &local_path,
                    MULTIPART_PART_SIZE_BYTES,
                )
                .await;
            }

            let file = tokio::fs::File::open(&local_path).await?;
            let stream = ReaderStream::new(file);
            let now = Utc::now();
            let signed = sign_s3_request_with_hash(
                &config,
                "PUT",
                &host,
                &canonical_uri,
                "UNSIGNED-PAYLOAD",
                now,
            );
            let req = attach_signed_headers(client.put(&url), &config, &host, &signed)
                .header("Content-Length", file_len.to_string());
            let resp = req
                .body(reqwest::Body::wrap_stream(stream))
                .send()
                .await
                .map_err(|e| MediaError::StorageError(format!("S3 streaming PUT failed: {e}")))?;

            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                return Err(MediaError::StorageError(format!(
                    "S3 PUT returned HTTP {status}: {body}"
                )));
            }
            Ok(())
        })
    }

    fn get_object_to_cache_sync(&self, full_key: &str, cache_rel: &str) -> Result<(), MediaError> {
        let (root, dest) = self.local_cache.validate_confined_write_target(cache_rel)?;
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
            let canon_parent = std::fs::canonicalize(parent).map_err(|e| {
                MediaError::StorageError(format!(
                    "cannot canonicalize cache parent '{}': {e}",
                    parent.display()
                ))
            })?;
            if !canon_parent.starts_with(&root) {
                return Err(MediaError::StorageError(format!(
                    "cache parent '{}' escapes workspace root '{}'",
                    canon_parent.display(),
                    root.display()
                )));
            }
        }
        let file_name = dest
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("s3_obj");
        let tmp = dest.with_file_name(format!(".{file_name}.{}.tmp", Uuid::new_v4()));

        let (url, host, canonical_uri) = self.build_object_url(full_key)?;
        let config = self.config.clone();
        let client = self.http_client.clone();
        let tmp_clone = tmp.clone();
        let dest_clone = dest.clone();

        let written_bytes = run_blocking_http(move || async move {
            let now = Utc::now();
            let signed = sign_s3_request(&config, "GET", &host, &canonical_uri, b"", now);
            let req = attach_signed_headers(client.get(&url), &config, &host, &signed);
            let resp = req
                .send()
                .await
                .map_err(|e| MediaError::StorageError(format!("S3 GET failed: {e}")))?;

            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                return Err(MediaError::StorageError(format!(
                    "S3 GET returned HTTP {status}: {body}"
                )));
            }

            let mut file = tokio::fs::File::create(&tmp_clone).await?;
            let mut stream = resp.bytes_stream();
            let mut written_bytes: u64 = 0;
            while let Some(chunk) = stream.next().await {
                let bytes = match chunk {
                    Ok(b) => b,
                    Err(e) => {
                        drop(file);
                        let _ = tokio::fs::remove_file(&tmp_clone).await;
                        return Err(MediaError::StorageError(format!(
                            "S3 GET stream error: {e}"
                        )));
                    }
                };
                if let Err(e) = file.write_all(&bytes).await {
                    drop(file);
                    let _ = tokio::fs::remove_file(&tmp_clone).await;
                    return Err(MediaError::Io(e));
                }
                written_bytes = written_bytes.saturating_add(bytes.len() as u64);
            }
            if let Err(e) = file.flush().await {
                drop(file);
                let _ = tokio::fs::remove_file(&tmp_clone).await;
                return Err(MediaError::Io(e));
            }
            drop(file);
            if let Err(e) = tokio::fs::rename(&tmp_clone, &dest_clone).await {
                let _ = tokio::fs::remove_file(&tmp_clone).await;
                return Err(MediaError::Io(e));
            }
            Ok(written_bytes)
        })?;

        self.record_cache_write(written_bytes);
        self.schedule_evict_s3_cache_if_needed();
        Ok(())
    }

    fn validate_readable_paths_slice<S: AsRef<str>>(
        &self,
        raw_paths: &[S],
    ) -> Result<(), MediaError> {
        struct PendingHeadCheck {
            url: String,
            host: String,
            canonical_uri: String,
            local_fallback_error: Option<String>,
        }

        let mut seen_keys = HashSet::new();
        let mut pending: Vec<PendingHeadCheck> = Vec::new();

        for raw in raw_paths {
            let raw_path = raw.as_ref();
            if raw_path.starts_with("s3://") {
                let (_bucket, clean_key) = self.parse_s3_uri(raw_path)?;
                let cache_rel = self.cache_relative_key(&clean_key);
                if self.local_cache.resolve_readable_path(&cache_rel).is_ok() {
                    continue;
                }
                if seen_keys.insert(clean_key.clone()) {
                    let (url, host, canonical_uri) = self.build_object_url(&clean_key)?;
                    pending.push(PendingHeadCheck {
                        url,
                        host,
                        canonical_uri,
                        local_fallback_error: None,
                    });
                }
                continue;
            }

            match self.local_cache.resolve_readable_path(raw_path) {
                Ok(_) => {}
                Err(local_err) => {
                    if !should_fallback_to_s3(raw_path, &local_err) {
                        return Err(local_err);
                    }
                    let full_key = self.object_key(raw_path)?;
                    let cache_rel = self.cache_relative_key(&full_key);
                    if self.local_cache.resolve_readable_path(&cache_rel).is_ok() {
                        continue;
                    }
                    if seen_keys.insert(full_key.clone()) {
                        let (url, host, canonical_uri) = self.build_object_url(&full_key)?;
                        pending.push(PendingHeadCheck {
                            url,
                            host,
                            canonical_uri,
                            local_fallback_error: Some(local_err.to_string()),
                        });
                    }
                }
            }
        }

        if pending.is_empty() {
            return Ok(());
        }

        let config = Arc::new(self.config.clone());
        let client = self.http_client.clone();
        let concurrency = self
            .config
            .multipart_concurrency
            .clamp(MIN_MULTIPART_CONCURRENCY, MAX_MULTIPART_CONCURRENCY);

        run_blocking_http(move || async move {
            if pending.len() == 1 {
                let item = pending.into_iter().next().unwrap();
                return head_object_async(
                    &client,
                    &config,
                    &item.url,
                    &item.host,
                    &item.canonical_uri,
                )
                .await
                .map_err(|s3_err| wrap_local_fallback_error(item.local_fallback_error, s3_err));
            }

            let semaphore = Arc::new(Semaphore::new(concurrency));
            let mut join_set: JoinSet<Result<(), MediaError>> = JoinSet::new();

            for item in pending {
                let permit = loop {
                    if join_set.is_empty() {
                        break semaphore.clone().acquire_owned().await.map_err(|_| {
                            MediaError::StorageError(
                                "S3 HEAD validation semaphore closed".to_string(),
                            )
                        })?;
                    }
                    tokio::select! {
                        biased;
                        Some(res) = join_set.join_next() => {
                            match res {
                                Ok(Ok(())) => {}
                                Ok(Err(err)) => {
                                    join_set.abort_all();
                                    while join_set.join_next().await.is_some() {}
                                    return Err(err);
                                }
                                Err(join_err) => {
                                    join_set.abort_all();
                                    while join_set.join_next().await.is_some() {}
                                    return Err(MediaError::StorageError(format!(
                                        "S3 HEAD validation task failed: {join_err}"
                                    )));
                                }
                            }
                        }
                        permit_res = semaphore.clone().acquire_owned() => {
                            break permit_res.map_err(|_| {
                                MediaError::StorageError(
                                    "S3 HEAD validation semaphore closed".to_string(),
                                )
                            })?;
                        }
                    }
                };

                let task_client = client.clone();
                let task_config = Arc::clone(&config);
                join_set.spawn(async move {
                    let _permit = permit;
                    head_object_async(
                        &task_client,
                        &task_config,
                        &item.url,
                        &item.host,
                        &item.canonical_uri,
                    )
                    .await
                    .map_err(|s3_err| wrap_local_fallback_error(item.local_fallback_error, s3_err))
                });
            }

            while let Some(res) = join_set.join_next().await {
                match res {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => {
                        join_set.abort_all();
                        while join_set.join_next().await.is_some() {}
                        return Err(err);
                    }
                    Err(join_err) => {
                        join_set.abort_all();
                        while join_set.join_next().await.is_some() {}
                        return Err(MediaError::StorageError(format!(
                            "S3 HEAD validation task failed: {join_err}"
                        )));
                    }
                }
            }

            Ok(())
        })
    }
}

fn should_fallback_to_s3(raw_path: &str, local_err: &MediaError) -> bool {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() || trimmed.contains("://") || !Path::new(raw_path).is_relative() {
        return false;
    }
    let detail = match local_err {
        MediaError::StorageError(inner) => inner.as_str(),
        _ => return false,
    };
    let lower = detail.to_ascii_lowercase();
    !(lower.contains("escapes workspace")
        || lower.contains("not allowed")
        || lower.contains("denied")
        || lower.contains("is not a regular file")
        || lower.contains("must not be empty")
        || lower.contains("workspace root"))
}

fn wrap_local_fallback_error(local_err: Option<String>, s3_err: MediaError) -> MediaError {
    match local_err {
        Some(local_msg) => MediaError::StorageError(format!(
            "local lookup failed ({local_msg}); S3 fallback failed ({s3_err})"
        )),
        None => s3_err,
    }
}

async fn head_object_async(
    client: &reqwest::Client,
    config: &S3StorageConfig,
    url: &str,
    host: &str,
    canonical_uri: &str,
) -> Result<(), MediaError> {
    let now = Utc::now();
    let signed = sign_s3_request(config, "HEAD", host, canonical_uri, b"", now);
    let req = attach_signed_headers(client.head(url), config, host, &signed);
    let resp = req
        .send()
        .await
        .map_err(|e| MediaError::StorageError(format!("S3 HEAD failed: {e}")))?;

    let status = resp.status();
    if status.is_success() {
        return Ok(());
    }
    match status.as_u16() {
        404 => Err(MediaError::StorageError(format!(
            "S3 HEAD returned HTTP {status}: object not found"
        ))),
        403 => Err(MediaError::StorageError(format!(
            "S3 HEAD returned HTTP {status}: access denied"
        ))),
        _ => Err(MediaError::StorageError(format!(
            "S3 HEAD returned HTTP {status}"
        ))),
    }
}

fn attach_signed_headers(
    mut req: reqwest::RequestBuilder,
    config: &S3StorageConfig,
    host: &str,
    signed: &SignedS3Headers,
) -> reqwest::RequestBuilder {
    req = req
        .header("Host", host)
        .header("x-amz-date", &signed.amz_date)
        .header("x-amz-content-sha256", &signed.payload_sha256)
        .header("Authorization", &signed.authorization);
    if let Some(tok) = config
        .session_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        req = req.header("x-amz-security-token", tok);
    }
    req
}

async fn put_file_multipart_async(
    client: &reqwest::Client,
    config: &S3StorageConfig,
    base_url: &str,
    host: &str,
    canonical_uri: &str,
    local_path: &Path,
    part_size: usize,
) -> Result<(), MediaError> {
    let effective_part_size = part_size.max(1024);
    let file_len = tokio::fs::metadata(local_path).await?.len();
    let expected_parts = if file_len == 0 {
        1
    } else {
        file_len.div_ceil(effective_part_size as u64)
    };
    if expected_parts > MAX_MULTIPART_PARTS {
        return Err(MediaError::StorageError(
            "S3 multipart upload exceeded 10,000 part limit".to_string(),
        ));
    }

    // 1. CreateMultipartUpload: POST {url}?uploads
    let init_url = format!("{base_url}?uploads");
    let init_signed = sign_s3_request_with_query(
        config,
        "POST",
        host,
        canonical_uri,
        "uploads=",
        &sha256_hex(b""),
        Utc::now(),
    );
    let init_resp = attach_signed_headers(client.post(&init_url), config, host, &init_signed)
        .send()
        .await
        .map_err(|e| MediaError::StorageError(format!("S3 CreateMultipartUpload failed: {e}")))?;
    if !init_resp.status().is_success() {
        let status = init_resp.status();
        let body = init_resp.text().await.unwrap_or_default();
        return Err(MediaError::StorageError(format!(
            "S3 CreateMultipartUpload returned HTTP {status}: {body}"
        )));
    }
    let init_xml = init_resp.text().await.unwrap_or_default();
    let upload_id = extract_xml_tag(&init_xml, "UploadId").ok_or_else(|| {
        MediaError::StorageError("S3 CreateMultipartUpload response missing <UploadId>".to_string())
    })?;
    let encoded_upload_id = encode_uri_component(&upload_id);

    // 2. Upload parts concurrently with bounded concurrency and sequential disk reads
    let concurrency = config
        .multipart_concurrency
        .clamp(MIN_MULTIPART_CONCURRENCY, MAX_MULTIPART_CONCURRENCY);
    let config_arc = Arc::new(config.clone());
    let base_url_arc: Arc<str> = Arc::from(base_url);
    let host_arc: Arc<str> = Arc::from(host);
    let canonical_uri_arc: Arc<str> = Arc::from(canonical_uri);
    let encoded_upload_id_arc: Arc<str> = Arc::from(encoded_upload_id.as_str());

    let upload_res: Result<Vec<(u32, String)>, MediaError> = async {
        let mut file = tokio::fs::File::open(local_path).await?;
        let semaphore = Arc::new(Semaphore::new(concurrency));
        let mut join_set: JoinSet<Result<(u32, String), MediaError>> = JoinSet::new();
        let mut completed_parts: Vec<(u32, String)> = Vec::with_capacity(expected_parts as usize);
        let mut read_buf = vec![0u8; effective_part_size.min(256 * 1024)];
        let mut part_number: u32 = 0;

        loop {
            let permit = loop {
                if join_set.is_empty() {
                    break semaphore.clone().acquire_owned().await.map_err(|_| {
                        MediaError::StorageError("S3 multipart upload semaphore closed".to_string())
                    })?;
                }
                tokio::select! {
                    biased;
                    Some(res) = join_set.join_next() => {
                        match res {
                            Ok(Ok(part)) => completed_parts.push(part),
                            Ok(Err(err)) => {
                                join_set.abort_all();
                                while join_set.join_next().await.is_some() {}
                                return Err(err);
                            }
                            Err(join_err) => {
                                join_set.abort_all();
                                while join_set.join_next().await.is_some() {}
                                return Err(MediaError::StorageError(format!(
                                    "S3 multipart upload task failed: {join_err}"
                                )));
                            }
                        }
                    }
                    permit_res = semaphore.clone().acquire_owned() => {
                        break permit_res.map_err(|_| {
                            MediaError::StorageError(
                                "S3 multipart upload semaphore closed".to_string(),
                            )
                        })?;
                    }
                }
            };

            let mut chunk = Vec::with_capacity(effective_part_size);
            while chunk.len() < effective_part_size {
                let to_read = (effective_part_size - chunk.len()).min(read_buf.len());
                let n = match file.read(&mut read_buf[..to_read]).await {
                    Ok(n) => n,
                    Err(e) => {
                        join_set.abort_all();
                        while join_set.join_next().await.is_some() {}
                        return Err(MediaError::Io(e));
                    }
                };
                if n == 0 {
                    break;
                }
                chunk.extend_from_slice(&read_buf[..n]);
            }
            if chunk.is_empty() && part_number > 0 {
                drop(permit);
                break;
            }
            if u64::from(part_number) >= MAX_MULTIPART_PARTS {
                drop(permit);
                join_set.abort_all();
                while join_set.join_next().await.is_some() {}
                return Err(MediaError::StorageError(
                    "S3 multipart upload exceeded 10,000 part limit".to_string(),
                ));
            }
            part_number += 1;

            let task_client = client.clone();
            let task_config = Arc::clone(&config_arc);
            let task_base_url = Arc::clone(&base_url_arc);
            let task_host = Arc::clone(&host_arc);
            let task_canonical_uri = Arc::clone(&canonical_uri_arc);
            let task_upload_id = Arc::clone(&encoded_upload_id_arc);

            join_set.spawn(async move {
                let _permit = permit;
                let query = format!("partNumber={part_number}&uploadId={task_upload_id}");
                let part_url = format!("{task_base_url}?{query}");
                let (chunk, payload_hash) = tokio::task::spawn_blocking(move || {
                    let hash = sha256_hex(&chunk);
                    (chunk, hash)
                })
                .await
                .map_err(|e| {
                    MediaError::StorageError(format!(
                        "S3 UploadPart {part_number} hash task failed: {e}"
                    ))
                })?;
                let signed = sign_s3_request_with_query(
                    &task_config,
                    "PUT",
                    &task_host,
                    &task_canonical_uri,
                    &query,
                    &payload_hash,
                    Utc::now(),
                );
                let resp = attach_signed_headers(
                    task_client.put(&part_url),
                    &task_config,
                    &task_host,
                    &signed,
                )
                .header("Content-Length", chunk.len().to_string())
                .body(chunk)
                .send()
                .await
                .map_err(|e| {
                    MediaError::StorageError(format!("S3 UploadPart {part_number} failed: {e}"))
                })?;
                if !resp.status().is_success() {
                    let status = resp.status();
                    let body = resp.text().await.unwrap_or_default();
                    return Err(MediaError::StorageError(format!(
                        "S3 UploadPart {part_number} returned HTTP {status}: {body}"
                    )));
                }
                let etag = resp
                    .headers()
                    .get("etag")
                    .and_then(|v| v.to_str().ok())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        MediaError::StorageError(format!(
                            "S3 UploadPart {part_number} response missing ETag header"
                        ))
                    })?;
                Ok((part_number, etag))
            });
        }

        while let Some(res) = join_set.join_next().await {
            match res {
                Ok(Ok(part)) => completed_parts.push(part),
                Ok(Err(err)) => {
                    join_set.abort_all();
                    while join_set.join_next().await.is_some() {}
                    return Err(err);
                }
                Err(join_err) => {
                    join_set.abort_all();
                    while join_set.join_next().await.is_some() {}
                    return Err(MediaError::StorageError(format!(
                        "S3 multipart upload task failed: {join_err}"
                    )));
                }
            }
        }

        Ok(completed_parts)
    }
    .await;

    let mut parts = match upload_res {
        Ok(p) => p,
        Err(err) => {
            abort_multipart_upload(
                client,
                config,
                base_url,
                host,
                canonical_uri,
                &encoded_upload_id,
            )
            .await;
            return Err(err);
        }
    };

    // 3. CompleteMultipartUpload: POST {url}?uploadId={id} (S3 requires ascending PartNumber order)
    parts.sort_by_key(|(num, _)| *num);
    let mut xml = String::from("<CompleteMultipartUpload>");
    for (num, etag) in &parts {
        xml.push_str(&format!(
            "<Part><PartNumber>{num}</PartNumber><ETag>{etag}</ETag></Part>"
        ));
    }
    xml.push_str("</CompleteMultipartUpload>");

    let complete_query = format!("uploadId={encoded_upload_id}");
    let complete_url = format!("{base_url}?{complete_query}");
    let complete_bytes = xml.into_bytes();
    let complete_signed = sign_s3_request_with_query(
        config,
        "POST",
        host,
        canonical_uri,
        &complete_query,
        &sha256_hex(&complete_bytes),
        Utc::now(),
    );
    let complete_resp =
        attach_signed_headers(client.post(&complete_url), config, host, &complete_signed)
            .header("Content-Type", "application/xml")
            .body(complete_bytes)
            .send()
            .await;

    match complete_resp {
        Ok(resp) if resp.status().is_success() => {
            let body = resp.text().await.unwrap_or_default();
            if body.contains("<Error>") {
                abort_multipart_upload(
                    client,
                    config,
                    base_url,
                    host,
                    canonical_uri,
                    &encoded_upload_id,
                )
                .await;
                return Err(MediaError::StorageError(format!(
                    "S3 CompleteMultipartUpload returned error body: {body}"
                )));
            }
            Ok(())
        }
        Ok(resp) => {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            abort_multipart_upload(
                client,
                config,
                base_url,
                host,
                canonical_uri,
                &encoded_upload_id,
            )
            .await;
            Err(MediaError::StorageError(format!(
                "S3 CompleteMultipartUpload returned HTTP {status}: {body}"
            )))
        }
        Err(e) => {
            abort_multipart_upload(
                client,
                config,
                base_url,
                host,
                canonical_uri,
                &encoded_upload_id,
            )
            .await;
            Err(MediaError::StorageError(format!(
                "S3 CompleteMultipartUpload failed: {e}"
            )))
        }
    }
}

async fn abort_multipart_upload(
    client: &reqwest::Client,
    config: &S3StorageConfig,
    base_url: &str,
    host: &str,
    canonical_uri: &str,
    encoded_upload_id: &str,
) {
    let query = format!("uploadId={encoded_upload_id}");
    let url = format!("{base_url}?{query}");
    let signed = sign_s3_request_with_query(
        config,
        "DELETE",
        host,
        canonical_uri,
        &query,
        &sha256_hex(b""),
        Utc::now(),
    );
    let _ = attach_signed_headers(client.delete(&url), config, host, &signed)
        .send()
        .await;
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    let val = xml[start..end].trim();
    (!val.is_empty()).then(|| val.to_string())
}

fn collect_cache_files(dir: &Path, out: &mut Vec<(PathBuf, u64, SystemTime)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_cache_files(&path, out);
        } else if path.is_file() {
            if path.extension().and_then(|e| e.to_str()) == Some("tmp") {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                let mtime = meta
                    .modified()
                    .or_else(|_| meta.accessed())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                out.push((path, meta.len(), mtime));
            }
        }
    }
}

fn evict_cache_dir_lru(cache_dir: &Path, max_bytes: u64) -> u64 {
    if !cache_dir.is_dir() {
        return 0;
    }
    let mut files = Vec::new();
    collect_cache_files(cache_dir, &mut files);
    let mut total: u64 = files.iter().map(|(_, len, _)| *len).sum();
    if total <= max_bytes {
        return total;
    }
    // Sort oldest-first by modification time
    files.sort_by_key(|(_, _, mtime)| *mtime);
    for (path, len, _) in files {
        if total <= max_bytes {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
    total
}

fn touch_cache_file(path: &Path) {
    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(path) {
        let _ = f.set_modified(SystemTime::now());
    }
}

impl AssetStorage for S3Storage {
    fn backend_kind(&self) -> &'static str {
        "s3"
    }

    fn resolve_readable_path(&self, raw_path: &str) -> Result<PathBuf, MediaError> {
        if raw_path.starts_with("s3://") {
            let (_bucket, clean_key) = self.parse_s3_uri(raw_path)?;
            let cache_rel = self.cache_relative_key(&clean_key);
            if let Ok(existing) = self.local_cache.resolve_readable_path(&cache_rel) {
                touch_cache_file(&existing);
                return Ok(existing);
            }
            self.get_object_to_cache_sync(&clean_key, &cache_rel)?;
            return self.local_cache.resolve_readable_path(&cache_rel);
        }

        match self.local_cache.resolve_readable_path(raw_path) {
            Ok(path) => Ok(path),
            Err(local_err) => {
                if Path::new(raw_path).is_relative() {
                    let full_key = self.object_key(raw_path)?;
                    let cache_rel = self.cache_relative_key(&full_key);
                    if let Ok(cached) = self.local_cache.resolve_readable_path(&cache_rel) {
                        touch_cache_file(&cached);
                        return Ok(cached);
                    }
                    self.get_object_to_cache_sync(&full_key, &cache_rel)
                        .map_err(|s3_err| {
                            MediaError::StorageError(format!(
                                "local lookup failed ({local_err}); S3 fallback failed ({s3_err})"
                            ))
                        })?;
                    return self.local_cache.resolve_readable_path(&cache_rel);
                }
                Err(local_err)
            }
        }
    }

    fn resolve_existing_readable_path(&self, raw_path: &str) -> Result<PathBuf, MediaError> {
        if raw_path.starts_with("s3://") {
            let (_bucket, clean_key) = self.parse_s3_uri(raw_path)?;
            let cache_rel = self.cache_relative_key(&clean_key);
            return self.local_cache.resolve_readable_path(&cache_rel);
        }

        match self.local_cache.resolve_readable_path(raw_path) {
            Ok(path) => Ok(path),
            Err(local_err) => {
                if Path::new(raw_path).is_relative() {
                    let full_key = self.object_key(raw_path)?;
                    let cache_rel = self.cache_relative_key(&full_key);
                    if let Ok(cached) = self.local_cache.resolve_readable_path(&cache_rel) {
                        return Ok(cached);
                    }
                }
                Err(local_err)
            }
        }
    }

    fn validate_readable_path(&self, raw_path: &str) -> Result<(), MediaError> {
        self.validate_readable_paths_slice(&[raw_path])
    }

    fn validate_readable_paths(&self, raw_paths: &[String]) -> Result<(), MediaError> {
        self.validate_readable_paths_slice(raw_paths)
    }

    fn save_bytes(&self, relative_key: &str, bytes: &[u8]) -> Result<PathBuf, MediaError> {
        let (root, dest) = self
            .local_cache
            .validate_confined_write_target(relative_key)?;
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
            let canon_parent = std::fs::canonicalize(parent).map_err(|e| {
                MediaError::StorageError(format!("cannot canonicalize '{}': {e}", parent.display()))
            })?;
            if !canon_parent.starts_with(&root) {
                return Err(MediaError::StorageError(format!(
                    "parent '{}' escapes workspace root '{}'",
                    canon_parent.display(),
                    root.display()
                )));
            }
        }
        let file_name = dest.file_name().and_then(|n| n.to_str()).unwrap_or("blob");
        let tmp = dest.with_file_name(format!(".{file_name}.{}.tmp", Uuid::new_v4()));
        if let Err(err) = std::fs::write(&tmp, bytes) {
            let _ = std::fs::remove_file(&tmp);
            return Err(MediaError::Io(err));
        }

        let full_key = self.object_key(relative_key)?;
        if let Err(err) = self.put_bytes_sync(&full_key, bytes.to_vec()) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err);
        }
        self.invalidate_cached_object(&full_key);

        if let Err(err) = std::fs::rename(&tmp, &dest) {
            let _ = std::fs::remove_file(&tmp);
            return Err(MediaError::Io(err));
        }
        Ok(dest)
    }

    fn sync_file(&self, relative_key: &str, local_path: &Path) -> Result<String, MediaError> {
        let full_key = self.object_key(relative_key)?;
        self.put_file_stream_sync(&full_key, local_path.to_path_buf())?;
        self.invalidate_cached_object(&full_key);
        Ok(format!("s3://{}/{full_key}", self.config.bucket))
    }
}

fn run_blocking_http<F, Fut, T>(op: F) -> Result<T, MediaError>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<T, MediaError>> + Send + 'static,
    T: Send + 'static,
{
    let rt = shared_s3_runtime()?;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    rt.spawn(async move {
        let res = op().await;
        let _ = tx.send(res);
    });
    rx.recv()
        .map_err(|_| MediaError::StorageError("S3 HTTP worker task cancelled".to_string()))?
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedS3Headers {
    pub amz_date: String,
    pub payload_sha256: String,
    pub authorization: String,
}

fn sha256_hex(payload: &[u8]) -> String {
    hex_lower(digest::digest(&digest::SHA256, payload).as_ref())
}

pub fn sign_s3_request(
    config: &S3StorageConfig,
    method: &str,
    host: &str,
    canonical_uri: &str,
    payload: &[u8],
    now: DateTime<Utc>,
) -> SignedS3Headers {
    let payload_sha256 = sha256_hex(payload);
    sign_s3_request_with_hash(config, method, host, canonical_uri, &payload_sha256, now)
}

pub fn sign_s3_request_with_hash(
    config: &S3StorageConfig,
    method: &str,
    host: &str,
    canonical_uri: &str,
    payload_sha256: &str,
    now: DateTime<Utc>,
) -> SignedS3Headers {
    sign_s3_request_with_query(config, method, host, canonical_uri, "", payload_sha256, now)
}

pub fn sign_s3_request_with_query(
    config: &S3StorageConfig,
    method: &str,
    host: &str,
    canonical_uri: &str,
    canonical_query: &str,
    payload_sha256: &str,
    now: DateTime<Utc>,
) -> SignedS3Headers {
    let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
    let date_stamp = now.format("%Y%m%d").to_string();

    let trimmed_tok = config
        .session_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (canonical_headers, signed_headers) = if let Some(tok) = trimmed_tok {
        (
            format!(
                "host:{}\nx-amz-content-sha256:{}\nx-amz-date:{}\nx-amz-security-token:{}\n",
                host.trim().to_ascii_lowercase(),
                payload_sha256,
                amz_date,
                tok
            ),
            "host;x-amz-content-sha256;x-amz-date;x-amz-security-token",
        )
    } else {
        (
            format!(
                "host:{}\nx-amz-content-sha256:{}\nx-amz-date:{}\n",
                host.trim().to_ascii_lowercase(),
                payload_sha256,
                amz_date
            ),
            "host;x-amz-content-sha256;x-amz-date",
        )
    };

    let canonical_request = format!(
        "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_sha256}"
    );
    let canonical_request_hash =
        hex_lower(digest::digest(&digest::SHA256, canonical_request.as_bytes()).as_ref());

    let credential_scope = format!("{date_stamp}/{}/s3/aws4_request", config.region);
    let string_to_sign =
        format!("AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{canonical_request_hash}");

    let k_secret = format!("AWS4{}", config.secret_access_key);
    let k_date = hmac_sha256(k_secret.as_bytes(), date_stamp.as_bytes());
    let k_region = hmac_sha256(&k_date, config.region.as_bytes());
    let k_service = hmac_sha256(&k_region, b"s3");
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hex_lower(&hmac_sha256(&k_signing, string_to_sign.as_bytes()));

    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}",
        config.access_key_id
    );

    SignedS3Headers {
        amz_date,
        payload_sha256: payload_sha256.to_string(),
        authorization,
    }
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let k = hmac::Key::new(hmac::HMAC_SHA256, key);
    hmac::sign(&k, data).as_ref().to_vec()
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn encode_s3_path(key: &str) -> String {
    key.split('/')
        .map(encode_uri_component)
        .collect::<Vec<_>>()
        .join("/")
}

fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let is_unreserved =
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if is_unreserved {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use std::collections::HashMap;
    use std::fs;
    use std::sync::Mutex;
    use tokio::net::TcpListener;

    fn sample_config(endpoint: Option<String>) -> S3StorageConfig {
        S3StorageConfig {
            bucket: "solaris-media".to_string(),
            region: "us-east-1".to_string(),
            endpoint,
            access_key_id: "AKIAIOSFODNN7EXAMPLE".to_string(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".to_string(),
            session_token: Some("sts-secret-token".to_string()),
            key_prefix: "studio".to_string(),
            force_path_style: true,
            timeout_secs: 60,
            multipart_concurrency: DEFAULT_MULTIPART_CONCURRENCY,
        }
    }

    #[test]
    fn redacts_secret_in_debug_and_computes_deterministic_sigv4() {
        assert!(parse_force_path_style(Some(""), true));
        assert!(!parse_force_path_style(Some("false"), true));
        assert!(should_disable_s3_backend("local", true));
        assert!(should_disable_s3_backend("local_fs", true));
        assert!(!should_disable_s3_backend("s3", false));
        assert!(!should_disable_s3_backend("", true));
        assert!(should_disable_s3_backend("", false));

        let cfg = sample_config(None);
        let dbg = format!("{cfg:?}");
        assert!(dbg.contains("[REDACTED]"));
        assert!(!dbg.contains("wJalrXUtnFEMI"));
        assert!(!dbg.contains("sts-secret-token"));

        // Verify force_path_style works even when endpoint is None
        let temp = std::env::temp_dir().join(format!("solaris_s3_url_{}", std::process::id()));
        let s3 = S3Storage::new(cfg.clone(), &temp, false);
        let (url, host, uri) = s3.build_object_url("studio/clip.mp4").unwrap();
        assert_eq!(host, "s3.us-east-1.amazonaws.com");
        assert_eq!(uri, "/solaris-media/studio/clip.mp4");
        assert_eq!(
            url,
            "https://s3.us-east-1.amazonaws.com/solaris-media/studio/clip.mp4"
        );
        let _ = fs::remove_dir_all(&temp);

        let fixed_time = Utc.with_ymd_and_hms(2026, 11, 23, 12, 0, 0).unwrap();
        let h1 = sign_s3_request(
            &cfg,
            "PUT",
            "solaris-media.s3.us-east-1.amazonaws.com",
            "/studio/clip.mp4",
            b"hello",
            fixed_time,
        );
        let h2 = sign_s3_request(
            &cfg,
            "PUT",
            "solaris-media.s3.us-east-1.amazonaws.com",
            "/studio/clip.mp4",
            b"hello",
            fixed_time,
        );
        assert_eq!(h1, h2);
        assert_eq!(h1.amz_date, "20261123T120000Z");
        assert!(h1.authorization.contains("x-amz-security-token"));
        let streamed = sign_s3_request_with_hash(
            &cfg,
            "PUT",
            "solaris-media.s3.us-east-1.amazonaws.com",
            "/studio/clip.mp4",
            "UNSIGNED-PAYLOAD",
            fixed_time,
        );
        assert_eq!(streamed.payload_sha256, "UNSIGNED-PAYLOAD");
    }

    #[test]
    fn rejects_traversal_bucket_mismatch_and_evicts_lru_cache() {
        let temp = std::env::temp_dir().join(format!("solaris_s3_neg_{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        let s3 = S3Storage::new(sample_config(None), &temp, false);
        assert!(s3.save_bytes("../bad.txt", b"x").is_err());
        assert!(s3.resolve_readable_path("s3://other-bucket/a.mp4").is_err());

        // Test LRU cache eviction deletes oldest files to respect max_bytes
        let cache_dir = temp.join(".s3-cache");
        fs::create_dir_all(&cache_dir).unwrap();
        let old_file = cache_dir.join("old.bin");
        let new_file = cache_dir.join("new.bin");
        fs::write(&old_file, vec![1u8; 60]).unwrap();
        let old_time = SystemTime::now() - Duration::from_secs(120);
        fs::OpenOptions::new()
            .write(true)
            .open(&old_file)
            .unwrap()
            .set_modified(old_time)
            .unwrap();
        fs::write(&new_file, vec![2u8; 60]).unwrap();

        evict_cache_dir_lru(&cache_dir, 80);
        assert!(!old_file.exists(), "oldest cached object should be evicted");
        assert!(new_file.exists(), "newest cached object should remain");

        let _ = fs::remove_dir_all(&temp);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn roundtrips_streaming_sync_cache_hit_multipart_and_atomic_save_bytes() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let store: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::new(Mutex::new(HashMap::new()));
        let get_count: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
        let head_count: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
        let bytes_transferred: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
        let mp_parts: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::new(Mutex::new(HashMap::new()));
        let store_bg = store.clone();
        let get_bg = get_count.clone();
        let head_bg = head_count.clone();
        let bytes_bg = bytes_transferred.clone();
        let mp_bg = mp_parts.clone();

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let store_conn = store_bg.clone();
                let get_conn = get_bg.clone();
                let head_conn = head_bg.clone();
                let bytes_conn = bytes_bg.clone();
                let mp_conn = mp_bg.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let header_end;
                    loop {
                        let n = sock.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = pos + 4;
                            break;
                        }
                    }
                    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
                    let mut lines = head.lines();
                    let req_line = lines.next().unwrap_or("");
                    let mut parts = req_line.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let path = parts.next().unwrap_or("").to_string();
                    let content_len: usize = lines
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            if k.eq_ignore_ascii_case("content-length") {
                                v.trim().parse().ok()
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0);
                    while buf.len() < header_end + content_len {
                        let n = sock.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    let body = buf[header_end..header_end + content_len].to_vec();

                    if method == "POST" && path.contains("?uploads") {
                        let xml = "<InitiateMultipartUploadResult><UploadId>up-123</UploadId></InitiateMultipartUploadResult>";
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            xml.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(xml.as_bytes()).await;
                    } else if method == "PUT" && path.contains("uploadId=up-123") {
                        mp_conn.lock().unwrap().insert(path.clone(), body);
                        let _ = sock
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nETag: \"etag-part\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            )
                            .await;
                    } else if method == "POST" && path.contains("uploadId=up-123") {
                        let xml = "<CompleteMultipartUploadResult><ETag>\"done\"</ETag></CompleteMultipartUploadResult>";
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            xml.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(xml.as_bytes()).await;
                    } else if method == "PUT" && path.contains("fail-put") {
                        let _ = sock
                            .write_all(
                                b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            )
                            .await;
                    } else if method == "PUT" {
                        store_conn.lock().unwrap().insert(path, body);
                        let _ = sock
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            )
                            .await;
                    } else if method == "GET" {
                        *get_conn.lock().unwrap() += 1;
                        let data = store_conn.lock().unwrap().get(&path).cloned();
                        if let Some(bytes) = data {
                            *bytes_conn.lock().unwrap() += bytes.len();
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                bytes.len()
                            );
                            let _ = sock.write_all(hdr.as_bytes()).await;
                            let _ = sock.write_all(&bytes).await;
                        } else {
                            let _ = sock
                                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                .await;
                        }
                    } else if method == "HEAD" {
                        *head_conn.lock().unwrap() += 1;
                        let len = store_conn.lock().unwrap().get(&path).map(Vec::len);
                        if let Some(byte_len) = len {
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {byte_len}\r\nConnection: close\r\n\r\n"
                            );
                            let _ = sock.write_all(hdr.as_bytes()).await;
                        } else {
                            let _ = sock
                                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                .await;
                        }
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });

        let temp = std::env::temp_dir().join(format!("solaris_s3_rt_{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        let cfg = sample_config(Some(format!("http://{addr}")));
        let s3 = S3Storage::new(cfg.clone(), &temp, false);
        assert_eq!(s3.backend_kind(), "s3");

        let local_src = temp.join("uploads/p1/clip.bin");
        fs::create_dir_all(local_src.parent().unwrap()).unwrap();
        fs::write(&local_src, b"solaris-s3-stream-payload").unwrap();

        let s3_put = s3.clone();
        let src_clone = local_src.clone();
        let s3_uri = tokio::task::spawn_blocking(move || {
            s3_put.sync_file("uploads/p1/clip.bin", &src_clone)
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(s3_uri, "s3://solaris-media/studio/uploads/p1/clip.bin");
        assert_eq!(
            store
                .lock()
                .unwrap()
                .get("/solaris-media/studio/uploads/p1/clip.bin")
                .map(Vec::as_slice),
            Some(b"solaris-s3-stream-payload".as_slice())
        );

        // Delete local file to force S3 validation via HEAD without populating .s3-cache or triggering GET
        fs::remove_file(&local_src).unwrap();
        let s3_head = s3.clone();
        tokio::task::spawn_blocking(move || {
            s3_head.validate_readable_path("s3://solaris-media/studio/uploads/p1/clip.bin")
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(*head_count.lock().unwrap(), 1);
        assert_eq!(*get_count.lock().unwrap(), 0);
        assert_eq!(*bytes_transferred.lock().unwrap(), 0);
        assert!(!temp.join(".s3-cache").exists());

        // Now resolve_readable_path forces S3 GET into .s3-cache, then verify relative-key cache hit avoids 2nd GET
        let s3_get1 = s3.clone();
        let refetched = tokio::task::spawn_blocking(move || {
            s3_get1.resolve_readable_path("uploads/p1/clip.bin")
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(fs::read(&refetched).unwrap(), b"solaris-s3-stream-payload");
        assert_eq!(*get_count.lock().unwrap(), 1);

        let s3_get2 = s3.clone();
        let cached_again = tokio::task::spawn_blocking(move || {
            s3_get2.resolve_readable_path("uploads/p1/clip.bin")
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(cached_again, refetched);
        assert_eq!(
            *get_count.lock().unwrap(),
            1,
            "expected .s3-cache hit on relative key"
        );

        // Overwriting via sync_file must invalidate stale .s3-cache so subsequent s3:// reads fetch new bytes
        fs::write(&local_src, b"solaris-s3-updated-payload").unwrap();
        let s3_sync2 = s3.clone();
        let src_clone2 = local_src.clone();
        tokio::task::spawn_blocking(move || s3_sync2.sync_file("uploads/p1/clip.bin", &src_clone2))
            .await
            .unwrap()
            .unwrap();
        assert!(
            !refetched.exists(),
            "expected sync_file to invalidate cached file at {}",
            refetched.display()
        );
        let s3_get3 = s3.clone();
        let fresh_from_s3 = tokio::task::spawn_blocking(move || {
            s3_get3.resolve_readable_path("s3://solaris-media/studio/uploads/p1/clip.bin")
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            fs::read(&fresh_from_s3).unwrap(),
            b"solaris-s3-updated-payload"
        );
        assert_eq!(*get_count.lock().unwrap(), 2);

        // Overwriting via save_bytes must also invalidate stale .s3-cache
        let s3_save = s3.clone();
        tokio::task::spawn_blocking(move || {
            s3_save.save_bytes("uploads/p1/clip.bin", b"solaris-s3-saved-bytes")
        })
        .await
        .unwrap()
        .unwrap();
        assert!(
            !fresh_from_s3.exists(),
            "expected save_bytes to invalidate cached file at {}",
            fresh_from_s3.display()
        );

        // save_bytes must preserve pre-existing local file if S3 PUT fails
        let existing_path = temp.join("uploads/fail-put.txt");
        fs::create_dir_all(existing_path.parent().unwrap()).unwrap();
        fs::write(&existing_path, b"original-content").unwrap();
        let s3_fail = s3.clone();
        let save_err = tokio::task::spawn_blocking(move || {
            s3_fail.save_bytes("uploads/fail-put.txt", b"new-content")
        })
        .await
        .unwrap();
        assert!(save_err.is_err());
        assert_eq!(fs::read(&existing_path).unwrap(), b"original-content");

        // Test multipart upload helper across 3 parts
        let big_local = temp.join("uploads/mp.bin");
        fs::write(&big_local, vec![42u8; 3000]).unwrap();
        let (url, host, uri) = s3.build_object_url("studio/uploads/mp.bin").unwrap();
        put_file_multipart_async(&s3.http_client, &cfg, &url, &host, &uri, &big_local, 1024)
            .await
            .unwrap();
        assert_eq!(mp_parts.lock().unwrap().len(), 3);

        let _ = fs::remove_dir_all(&temp);
    }

    async fn read_mock_http_request(
        sock: &mut tokio::net::TcpStream,
    ) -> Option<(String, String, Vec<u8>)> {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let header_end;
        loop {
            let n = sock.read(&mut tmp).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                header_end = pos + 4;
                break;
            }
        }
        let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let mut lines = head.lines();
        let req_line = lines.next().unwrap_or("");
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let path = parts.next().unwrap_or("").to_string();
        let content_len: usize = lines
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                if k.eq_ignore_ascii_case("content-length") {
                    v.trim().parse().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0);
        while buf.len() < header_end + content_len {
            let n = sock.read(&mut tmp).await.ok()?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        let body = buf[header_end..(header_end + content_len).min(buf.len())].to_vec();
        Some((method, path, body))
    }

    fn extract_query_param(path: &str, key: &str) -> Option<String> {
        let (_, query) = path.split_once('?')?;
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=')
                && k == key
            {
                return Some(v.to_string());
            }
        }
        None
    }

    #[test]
    fn parses_and_clamps_multipart_concurrency() {
        assert_eq!(parse_multipart_concurrency(None), 4);
        assert_eq!(parse_multipart_concurrency(Some("")), 4);
        assert_eq!(parse_multipart_concurrency(Some("not-a-number")), 4);
        assert_eq!(parse_multipart_concurrency(Some("-2")), 4);
        assert_eq!(parse_multipart_concurrency(Some("0")), 1);
        assert_eq!(parse_multipart_concurrency(Some("1")), 1);
        assert_eq!(parse_multipart_concurrency(Some(" 8 ")), 8);
        assert_eq!(parse_multipart_concurrency(Some("16")), 16);
        assert_eq!(parse_multipart_concurrency(Some("64")), 16);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rejects_over_10000_parts_before_create_multipart_and_supports_zero_byte_file() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let total_requests = Arc::new(AtomicUsize::new(0));
        let uploaded_parts: Arc<Mutex<HashMap<u32, Vec<u8>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let req_bg = total_requests.clone();
        let parts_bg = uploaded_parts.clone();

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let req_conn = req_bg.clone();
                let parts_conn = parts_bg.clone();
                tokio::spawn(async move {
                    let Some((method, path, body)) = read_mock_http_request(&mut sock).await else {
                        return;
                    };
                    req_conn.fetch_add(1, Ordering::SeqCst);
                    if method == "POST" && path.contains("?uploads") {
                        let xml = "<InitiateMultipartUploadResult><UploadId>up-zero</UploadId></InitiateMultipartUploadResult>";
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            xml.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(xml.as_bytes()).await;
                    } else if method == "PUT" && path.contains("uploadId=up-zero") {
                        let part_num: u32 = extract_query_param(&path, "partNumber")
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0);
                        parts_conn.lock().unwrap().insert(part_num, body);
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nETag: \"etag-{part_num}\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else if method == "POST" && path.contains("uploadId=up-zero") {
                        let xml = "<CompleteMultipartUploadResult><ETag>\"done\"</ETag></CompleteMultipartUploadResult>";
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            xml.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(xml.as_bytes()).await;
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });

        let temp = std::env::temp_dir().join(format!("solaris_s3_limits_{}", Uuid::new_v4()));
        fs::create_dir_all(&temp).unwrap();
        let cfg = sample_config(Some(format!("http://{addr}")));
        let s3 = S3Storage::new(cfg.clone(), &temp, false);
        let (url, host, uri) = s3.build_object_url("studio/uploads/limits.bin").unwrap();

        // 10,001 parts must be rejected before CreateMultipartUpload is ever called
        let oversized = temp.join("oversized.bin");
        let f = fs::File::create(&oversized).unwrap();
        f.set_len(10_001 * 1024).unwrap();
        let err =
            put_file_multipart_async(&s3.http_client, &cfg, &url, &host, &uri, &oversized, 1024)
                .await
                .unwrap_err();
        assert!(
            err.to_string().contains("10,000"),
            "expected 10,000 part limit error, got: {err}"
        );
        assert_eq!(
            total_requests.load(Ordering::SeqCst),
            0,
            "CreateMultipartUpload must not be called when part count exceeds 10,000"
        );

        // 0-byte file preserves single empty part upload behavior
        let empty_file = temp.join("empty.bin");
        fs::write(&empty_file, b"").unwrap();
        put_file_multipart_async(&s3.http_client, &cfg, &url, &host, &uri, &empty_file, 1024)
            .await
            .unwrap();
        let recorded = uploaded_parts.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded.get(&1).map(Vec::as_slice), Some(b"".as_slice()));

        let _ = fs::remove_dir_all(&temp);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn uploads_multipart_parts_concurrently_and_sorts_complete_xml_ascending() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let in_flight = Arc::new(AtomicUsize::new(0));
        let peak_in_flight = Arc::new(AtomicUsize::new(0));
        let uploaded_parts: Arc<Mutex<HashMap<u32, Vec<u8>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let complete_xml: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

        let in_flight_bg = in_flight.clone();
        let peak_bg = peak_in_flight.clone();
        let parts_bg = uploaded_parts.clone();
        let complete_bg = complete_xml.clone();

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let in_flight_c = in_flight_bg.clone();
                let peak_c = peak_bg.clone();
                let parts_c = parts_bg.clone();
                let complete_c = complete_bg.clone();
                tokio::spawn(async move {
                    let Some((method, path, body)) = read_mock_http_request(&mut sock).await else {
                        return;
                    };
                    if method == "POST" && path.contains("?uploads") {
                        let xml = "<InitiateMultipartUploadResult><UploadId>up-conc</UploadId></InitiateMultipartUploadResult>";
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            xml.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(xml.as_bytes()).await;
                    } else if method == "PUT" && path.contains("uploadId=up-conc") {
                        let current = in_flight_c.fetch_add(1, Ordering::SeqCst) + 1;
                        peak_c.fetch_max(current, Ordering::SeqCst);

                        let part_num: u32 = extract_query_param(&path, "partNumber")
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0);
                        // Inverted latency so later parts finish before earlier parts
                        let delay_ms = match part_num % 4 {
                            1 => 90,
                            2 => 65,
                            3 => 40,
                            _ => 15,
                        };
                        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                        parts_c.lock().unwrap().insert(part_num, body);
                        in_flight_c.fetch_sub(1, Ordering::SeqCst);

                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nETag: \"etag-part-{part_num}\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else if method == "POST" && path.contains("uploadId=up-conc") {
                        *complete_c.lock().unwrap() =
                            Some(String::from_utf8_lossy(&body).to_string());
                        let xml = "<CompleteMultipartUploadResult><ETag>\"done\"</ETag></CompleteMultipartUploadResult>";
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            xml.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(xml.as_bytes()).await;
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });

        let temp = std::env::temp_dir().join(format!("solaris_s3_conc_{}", Uuid::new_v4()));
        fs::create_dir_all(&temp).unwrap();
        let cfg = sample_config(Some(format!("http://{addr}")));
        let s3 = S3Storage::new(cfg.clone(), &temp, false);
        let (url, host, uri) = s3
            .build_object_url("studio/uploads/concurrent.bin")
            .unwrap();

        let mut payload = Vec::with_capacity(8 * 1024);
        for part_idx in 1u8..=8 {
            payload.extend(std::iter::repeat_n(part_idx, 1024));
        }
        let src = temp.join("concurrent.bin");
        fs::write(&src, &payload).unwrap();

        put_file_multipart_async(&s3.http_client, &cfg, &url, &host, &uri, &src, 1024)
            .await
            .unwrap();

        let observed_peak = peak_in_flight.load(Ordering::SeqCst);
        assert!(
            observed_peak >= 2,
            "expected at least 2 concurrent UploadPart requests in flight, observed {observed_peak}"
        );
        assert!(
            observed_peak <= cfg.multipart_concurrency,
            "peak in-flight parts ({observed_peak}) exceeded configured concurrency ({})",
            cfg.multipart_concurrency
        );

        let mut expected_xml = String::from("<CompleteMultipartUpload>");
        for part_num in 1..=8 {
            expected_xml.push_str(&format!(
                "<Part><PartNumber>{part_num}</PartNumber><ETag>\"etag-part-{part_num}\"</ETag></Part>"
            ));
        }
        expected_xml.push_str("</CompleteMultipartUpload>");
        assert_eq!(
            complete_xml.lock().unwrap().as_deref(),
            Some(expected_xml.as_str()),
            "CompleteMultipartUpload XML must list parts in strictly ascending PartNumber order"
        );

        let parts_map = uploaded_parts.lock().unwrap();
        assert_eq!(parts_map.len(), 8);
        let mut reassembled = Vec::with_capacity(payload.len());
        for part_num in 1u32..=8 {
            reassembled.extend_from_slice(parts_map.get(&part_num).unwrap());
        }
        assert_eq!(reassembled, payload);

        let _ = fs::remove_dir_all(&temp);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn benchmark_concurrent_multipart_upload_speedup_over_sequential() {
        use std::time::Instant;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let Some((method, path, _body)) = read_mock_http_request(&mut sock).await
                    else {
                        return;
                    };
                    if method == "POST" && path.contains("?uploads") {
                        let xml = "<InitiateMultipartUploadResult><UploadId>up-bench</UploadId></InitiateMultipartUploadResult>";
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            xml.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(xml.as_bytes()).await;
                    } else if method == "PUT" && path.contains("uploadId=up-bench") {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        let part_num = extract_query_param(&path, "partNumber")
                            .unwrap_or_else(|| "0".to_string());
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nETag: \"etag-{part_num}\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else if method == "POST" && path.contains("uploadId=up-bench") {
                        let xml = "<CompleteMultipartUploadResult><ETag>\"done\"</ETag></CompleteMultipartUploadResult>";
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            xml.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(xml.as_bytes()).await;
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });

        let temp = std::env::temp_dir().join(format!("solaris_s3_bench_{}", Uuid::new_v4()));
        fs::create_dir_all(&temp).unwrap();
        let src = temp.join("bench.bin");
        fs::write(&src, vec![7u8; 8 * 1024]).unwrap();

        let mut seq_cfg = sample_config(Some(format!("http://{addr}")));
        seq_cfg.multipart_concurrency = 1;
        let s3_seq = S3Storage::new(seq_cfg.clone(), &temp, false);
        let (url, host, uri) = s3_seq.build_object_url("studio/uploads/bench.bin").unwrap();

        let t0 = Instant::now();
        put_file_multipart_async(&s3_seq.http_client, &seq_cfg, &url, &host, &uri, &src, 1024)
            .await
            .unwrap();
        let sequential_duration = t0.elapsed();

        let mut conc_cfg = seq_cfg.clone();
        conc_cfg.multipart_concurrency = DEFAULT_MULTIPART_CONCURRENCY;
        let s3_conc = S3Storage::new(conc_cfg.clone(), &temp, false);

        let t1 = Instant::now();
        put_file_multipart_async(
            &s3_conc.http_client,
            &conc_cfg,
            &url,
            &host,
            &uri,
            &src,
            1024,
        )
        .await
        .unwrap();
        let concurrent_duration = t1.elapsed();

        let speedup =
            sequential_duration.as_secs_f64() / concurrent_duration.as_secs_f64().max(1e-6);
        eprintln!(
            "S3 multipart 8-part benchmark (50ms/part): sequential={:?} (concurrency=1), concurrent={:?} (concurrency={}), speedup={speedup:.2}x",
            sequential_duration, concurrent_duration, conc_cfg.multipart_concurrency
        );
        assert!(
            speedup >= 2.0,
            "expected at least 2.0x speedup over sequential upload, got {speedup:.2}x (seq={sequential_duration:?}, conc={concurrent_duration:?})"
        );

        let _ = fs::remove_dir_all(&temp);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn aborts_multipart_upload_and_cancels_remaining_tasks_on_part_failure() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let aborted = Arc::new(AtomicBool::new(false));
        let started_parts = Arc::new(AtomicUsize::new(0));
        let aborted_bg = aborted.clone();
        let started_bg = started_parts.clone();

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let aborted_c = aborted_bg.clone();
                let started_c = started_bg.clone();
                tokio::spawn(async move {
                    let Some((method, path, _body)) = read_mock_http_request(&mut sock).await
                    else {
                        return;
                    };
                    if method == "POST" && path.contains("?uploads") {
                        let xml = "<InitiateMultipartUploadResult><UploadId>up-fail</UploadId></InitiateMultipartUploadResult>";
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            xml.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(xml.as_bytes()).await;
                    } else if method == "PUT" && path.contains("uploadId=up-fail") {
                        started_c.fetch_add(1, Ordering::SeqCst);
                        let part_num: u32 = extract_query_param(&path, "partNumber")
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0);
                        if part_num == 2 {
                            let _ = sock
                                .write_all(
                                    b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 10\r\nConnection: close\r\n\r\npart error",
                                )
                                .await;
                        } else {
                            tokio::time::sleep(Duration::from_millis(300)).await;
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nETag: \"etag-{part_num}\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            );
                            let _ = sock.write_all(resp.as_bytes()).await;
                        }
                    } else if method == "DELETE" && path.contains("uploadId=up-fail") {
                        aborted_c.store(true, Ordering::SeqCst);
                        let _ = sock
                            .write_all(
                                b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            )
                            .await;
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });

        let temp = std::env::temp_dir().join(format!("solaris_s3_abort_{}", Uuid::new_v4()));
        fs::create_dir_all(&temp).unwrap();
        let cfg = sample_config(Some(format!("http://{addr}")));
        let s3 = S3Storage::new(cfg.clone(), &temp, false);
        let (url, host, uri) = s3.build_object_url("studio/uploads/fail.bin").unwrap();

        let src = temp.join("fail.bin");
        fs::write(&src, vec![9u8; 8 * 1024]).unwrap();

        let err = put_file_multipart_async(&s3.http_client, &cfg, &url, &host, &uri, &src, 1024)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("500"),
            "expected HTTP 500 error from failed part, got: {err}"
        );
        assert!(
            aborted.load(Ordering::SeqCst),
            "expected AbortMultipartUpload (DELETE ?uploadId=up-fail) to be sent on part failure"
        );
        let parts_started = started_parts.load(Ordering::SeqCst);
        assert!(
            parts_started < 8,
            "expected remaining parts to be cancelled after failure, but {parts_started}/8 parts started"
        );

        let _ = fs::remove_dir_all(&temp);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn resolve_existing_readable_path_checks_local_and_cache_without_fetching_or_touching() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let get_count: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
        let get_bg = get_count.clone();

        let server_task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let get_conn = get_bg.clone();
                tokio::spawn(async move {
                    let mut tmp = [0u8; 1024];
                    let _ = sock.read(&mut tmp).await;
                    *get_conn.lock().unwrap() += 1;
                    let _ = sock
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndata",
                        )
                        .await;
                    let _ = sock.shutdown().await;
                });
            }
        });

        let temp = std::env::temp_dir().join(format!(
            "solaris_s3_existing_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let _ = fs::remove_dir_all(&temp);
        let cfg = sample_config(Some(format!("http://{addr}")));
        let s3 = S3Storage::new(cfg, &temp, false);

        // 1) Uncached s3:// URI and uncached relative key must return Err with 0 GETs
        assert!(
            s3.resolve_existing_readable_path("s3://solaris-media/studio/uploads/missing.png")
                .is_err()
        );
        assert!(
            s3.resolve_existing_readable_path("uploads/missing.png")
                .is_err()
        );
        assert_eq!(*get_count.lock().unwrap(), 0);

        // 2) Pre-populated .s3-cache entry resolves for both s3:// URI and relative key without bumping mtime
        let cached_file = temp.join(".s3-cache/studio/uploads/cached.png");
        fs::create_dir_all(cached_file.parent().unwrap()).unwrap();
        fs::write(&cached_file, b"cached-png").unwrap();
        let old_time = SystemTime::now() - Duration::from_secs(300);
        fs::OpenOptions::new()
            .write(true)
            .open(&cached_file)
            .unwrap()
            .set_modified(old_time)
            .unwrap();
        let recorded_mtime = fs::metadata(&cached_file).unwrap().modified().unwrap();

        let by_uri = s3
            .resolve_existing_readable_path("s3://solaris-media/studio/uploads/cached.png")
            .expect("cached s3:// URI should resolve");
        let by_rel = s3
            .resolve_existing_readable_path("uploads/cached.png")
            .expect("cached relative key should resolve");
        assert_eq!(by_uri, fs::canonicalize(&cached_file).unwrap());
        assert_eq!(by_rel, by_uri);
        assert_eq!(
            fs::metadata(&cached_file).unwrap().modified().unwrap(),
            recorded_mtime,
            "resolve_existing_readable_path must not bump cache file mtime"
        );
        assert_eq!(*get_count.lock().unwrap(), 0);

        // 3) Existing local file resolves directly with 0 GETs
        let local_file = temp.join("uploads/local.png");
        fs::create_dir_all(local_file.parent().unwrap()).unwrap();
        fs::write(&local_file, b"local-png").unwrap();
        let local_resolved = s3
            .resolve_existing_readable_path("uploads/local.png")
            .expect("local file should resolve");
        assert_eq!(local_resolved, fs::canonicalize(&local_file).unwrap());
        assert_eq!(*get_count.lock().unwrap(), 0);

        server_task.abort();
        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn coalesced_eviction_serializes_concurrent_scans_and_limits_trailing_passes() {
        use std::sync::Barrier;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let temp = std::env::temp_dir().join(format!(
            "solaris_s3_evict_coalesce_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let _ = fs::remove_dir_all(&temp);
        let s3 = S3Storage::new(
            sample_config(Some("http://127.0.0.1:9".into())),
            &temp,
            false,
        );

        let barrier = Arc::new(Barrier::new(8));
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let total_passes = Arc::new(AtomicUsize::new(0));

        let mut handles = Vec::new();
        for _ in 0..8 {
            let s3_t = s3.clone();
            let barrier_t = Arc::clone(&barrier);
            let active_t = Arc::clone(&active);
            let max_active_t = Arc::clone(&max_active);
            let total_t = Arc::clone(&total_passes);
            handles.push(std::thread::spawn(move || {
                barrier_t.wait();
                s3_t.run_coalesced_eviction(|| {
                    let cur = active_t.fetch_add(1, Ordering::SeqCst) + 1;
                    max_active_t.fetch_max(cur, Ordering::SeqCst);
                    total_t.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(25));
                    active_t.fetch_sub(1, Ordering::SeqCst);
                });
            }));
        }
        for h in handles {
            h.join().expect("eviction thread should not panic");
        }

        assert_eq!(
            max_active.load(Ordering::SeqCst),
            1,
            "at most one eviction scan may run concurrently"
        );
        let passes = total_passes.load(Ordering::SeqCst);
        assert!(
            (1..=2).contains(&passes),
            "8 overlapping eviction requests should coalesce into 1..=2 passes, got {passes}"
        );
        assert!(!s3.eviction_running.load(Ordering::SeqCst));
        assert!(!s3.eviction_dirty.load(Ordering::SeqCst));

        let _ = fs::remove_dir_all(&temp);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_resolve_readable_path_cache_misses_coalesce_eviction_without_corruption() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let mut objects = HashMap::new();
        for i in 0..8 {
            let key = format!("/solaris-media/studio/uploads/batch/clip_{i}.bin");
            let payload =
                format!("solaris-concurrent-payload-{i:02}-{}", "x".repeat(1024)).into_bytes();
            objects.insert(key, payload);
        }
        let store = Arc::new(objects);
        let get_counts: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
        let store_bg = Arc::clone(&store);
        let counts_bg = Arc::clone(&get_counts);

        let server_task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let store_conn = Arc::clone(&store_bg);
                let counts_conn = Arc::clone(&counts_bg);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 2048];
                    loop {
                        let n = sock.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    let head = String::from_utf8_lossy(&buf);
                    let req_line = head.lines().next().unwrap_or("");
                    let mut parts = req_line.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let path = parts.next().unwrap_or("").to_string();

                    if method == "GET" {
                        *counts_conn.lock().unwrap().entry(path.clone()).or_insert(0) += 1;
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        if let Some(bytes) = store_conn.get(&path) {
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                bytes.len()
                            );
                            let _ = sock.write_all(hdr.as_bytes()).await;
                            let _ = sock.write_all(bytes).await;
                        } else {
                            let _ = sock
                                .write_all(
                                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                )
                                .await;
                        }
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });

        let temp = std::env::temp_dir().join(format!(
            "solaris_s3_concurrent_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let _ = fs::remove_dir_all(&temp);
        let cfg = sample_config(Some(format!("http://{addr}")));
        let s3 = S3Storage::new(cfg, &temp, false);

        let mut join_set = tokio::task::JoinSet::new();
        for i in 0..8 {
            let s3_clone = s3.clone();
            let uri = format!("s3://solaris-media/studio/uploads/batch/clip_{i}.bin");
            join_set.spawn_blocking(move || (i, s3_clone.resolve_readable_path(&uri)));
        }

        let mut resolved_count = 0usize;
        while let Some(joined) = join_set.join_next().await {
            let (i, res) = joined.expect("blocking task should not panic");
            let local_path = res.unwrap_or_else(|e| panic!("clip_{i} failed to resolve: {e}"));
            let actual = fs::read(&local_path).expect("resolved file must be readable");
            let expected = store
                .get(&format!("/solaris-media/studio/uploads/batch/clip_{i}.bin"))
                .unwrap();
            assert_eq!(&actual, expected, "payload corrupted for clip_{i}");
            resolved_count += 1;
        }
        assert_eq!(resolved_count, 8);

        {
            let counts = get_counts.lock().unwrap();
            assert_eq!(counts.len(), 8);
            for (k, &v) in counts.iter() {
                assert_eq!(v, 1, "expected exactly 1 GET for {k}, got {v}");
            }
        }
        let settle_deadline = std::time::Instant::now() + Duration::from_secs(2);
        while (s3.eviction_running.load(Ordering::SeqCst)
            || s3.eviction_dirty.load(Ordering::SeqCst))
            && std::time::Instant::now() < settle_deadline
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            !s3.eviction_running
                .load(std::sync::atomic::Ordering::SeqCst)
        );

        server_task.abort();
        let _ = fs::remove_dir_all(&temp);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn validate_readable_paths_checks_local_and_cache_first_and_maps_head_errors() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let store: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::new(Mutex::new(HashMap::new()));
        let get_count = Arc::new(AtomicUsize::new(0));
        let head_count = Arc::new(AtomicUsize::new(0));
        let bytes_transferred = Arc::new(AtomicUsize::new(0));
        let slow_abort_mode = Arc::new(std::sync::atomic::AtomicBool::new(false));

        {
            let mut map = store.lock().unwrap();
            map.insert(
                "/solaris-media/studio/uploads/remote_ok.mp4".to_string(),
                vec![1u8; 4096],
            );
            for i in 0..12 {
                if i != 1 {
                    map.insert(
                        format!("/solaris-media/studio/uploads/abort_{i}.mp4"),
                        vec![2u8; 1024],
                    );
                }
            }
        }

        let store_bg = store.clone();
        let get_bg = get_count.clone();
        let head_bg = head_count.clone();
        let bytes_bg = bytes_transferred.clone();
        let slow_bg = slow_abort_mode.clone();

        let server_task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let store_c = store_bg.clone();
                let get_c = get_bg.clone();
                let head_c = head_bg.clone();
                let bytes_c = bytes_bg.clone();
                let slow_c = slow_bg.clone();
                tokio::spawn(async move {
                    let Some((method, path, _body)) = read_mock_http_request(&mut sock).await
                    else {
                        return;
                    };
                    if method == "HEAD" {
                        head_c.fetch_add(1, Ordering::SeqCst);
                        if path.contains("forbidden") {
                            let _ = sock
                                .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                .await;
                        } else {
                            let maybe_len = store_c.lock().unwrap().get(&path).map(Vec::len);
                            if let Some(len) = maybe_len {
                                if slow_c.load(Ordering::SeqCst) {
                                    tokio::time::sleep(Duration::from_millis(200)).await;
                                }
                                let hdr = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
                                );
                                let _ = sock.write_all(hdr.as_bytes()).await;
                            } else {
                                let _ = sock
                                    .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                    .await;
                            }
                        }
                    } else if method == "GET" {
                        get_c.fetch_add(1, Ordering::SeqCst);
                        let maybe_bytes = store_c.lock().unwrap().get(&path).cloned();
                        if let Some(bytes) = maybe_bytes {
                            bytes_c.fetch_add(bytes.len(), Ordering::SeqCst);
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                bytes.len()
                            );
                            let _ = sock.write_all(hdr.as_bytes()).await;
                            let _ = sock.write_all(&bytes).await;
                        } else {
                            let _ = sock
                                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                .await;
                        }
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });

        let base = std::env::temp_dir().join(format!("solaris_s3_val_{}", Uuid::new_v4()));
        let workspace = base.join("workspace");
        fs::create_dir_all(&workspace).unwrap();
        let outside = base.join("outside.txt");
        fs::write(&outside, b"secret-outside").unwrap();

        let cfg = sample_config(Some(format!("http://{addr}")));
        let s3 = S3Storage::new(cfg, &workspace, false);

        // Local file and pre-populated .s3-cache file
        let local_file = workspace.join("uploads/local.mp4");
        fs::create_dir_all(local_file.parent().unwrap()).unwrap();
        fs::write(&local_file, b"local").unwrap();

        let cached_file = workspace.join(".s3-cache/studio/uploads/cached.mp4");
        fs::create_dir_all(cached_file.parent().unwrap()).unwrap();
        fs::write(&cached_file, b"cached").unwrap();
        let old_time = SystemTime::now() - Duration::from_secs(300);
        fs::OpenOptions::new()
            .write(true)
            .open(&cached_file)
            .unwrap()
            .set_modified(old_time)
            .unwrap();
        let recorded_mtime = fs::metadata(&cached_file).unwrap().modified().unwrap();

        let cred_file = workspace.join("agent_credentials.json");
        fs::write(&cred_file, b"{}").unwrap();

        // 1) Local and cached paths validate with 0 HEAD and 0 GET, without bumping cache mtime
        let s3_c = s3.clone();
        tokio::task::spawn_blocking(move || {
            s3_c.validate_readable_paths(&[
                "uploads/local.mp4".to_string(),
                "s3://solaris-media/studio/uploads/cached.mp4".to_string(),
                "uploads/cached.mp4".to_string(),
            ])
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(head_count.load(Ordering::SeqCst), 0);
        assert_eq!(get_count.load(Ordering::SeqCst), 0);
        assert_eq!(
            fs::metadata(&cached_file).unwrap().modified().unwrap(),
            recorded_mtime,
            "validate_readable_paths must not bump cache file mtime"
        );

        // 2) Local-first failures happen before any network call even when mixed with uncached S3 URI
        let invalid_cases = [
            ("../outside.txt", "escapes workspace"),
            ("agent_credentials.json", "denied"),
            ("http://169.254.169.254/latest/meta-data/", "not allowed"),
            (
                "s3://other-bucket/studio/uploads/remote_ok.mp4",
                "bucket mismatch",
            ),
            ("uploads", "not a regular file"),
            ("   ", "must not be empty"),
        ];
        for (bad_path, expected_substr) in invalid_cases {
            let s3_c = s3.clone();
            let bad = bad_path.to_string();
            let err = tokio::task::spawn_blocking(move || {
                s3_c.validate_readable_paths(&[
                    "s3://solaris-media/studio/uploads/remote_ok.mp4".to_string(),
                    bad,
                ])
            })
            .await
            .unwrap()
            .unwrap_err();
            assert!(
                err.to_string()
                    .to_ascii_lowercase()
                    .contains(expected_substr),
                "path '{bad_path}' expected substring '{expected_substr}', got: {err}"
            );
        }
        assert_eq!(
            head_count.load(Ordering::SeqCst),
            0,
            "local-first failures must never trigger S3 HEAD requests"
        );

        // 3) Deduplicated valid uncached S3 key via s3:// and relative path triggers exactly 1 HEAD, 0 GET
        let s3_c = s3.clone();
        tokio::task::spawn_blocking(move || {
            s3_c.validate_readable_paths(&[
                "s3://solaris-media/studio/uploads/remote_ok.mp4".to_string(),
                "uploads/remote_ok.mp4".to_string(),
                "s3://solaris-media/studio/uploads/remote_ok.mp4".to_string(),
            ])
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(head_count.load(Ordering::SeqCst), 1);
        assert_eq!(get_count.load(Ordering::SeqCst), 0);
        assert_eq!(bytes_transferred.load(Ordering::SeqCst), 0);
        assert!(
            !workspace
                .join(".s3-cache/studio/uploads/remote_ok.mp4")
                .exists()
        );

        // 4) 404 and 403 HEAD error mapping for direct s3:// URIs and relative-path fallbacks
        let s3_c = s3.clone();
        let err_404 = tokio::task::spawn_blocking(move || {
            s3_c.validate_readable_path("s3://solaris-media/studio/uploads/missing.mp4")
        })
        .await
        .unwrap()
        .unwrap_err()
        .to_string()
        .to_ascii_lowercase();
        assert!(
            err_404.contains("404") && err_404.contains("not found"),
            "got: {err_404}"
        );

        let s3_c = s3.clone();
        let err_403 = tokio::task::spawn_blocking(move || {
            s3_c.validate_readable_path("s3://solaris-media/studio/uploads/forbidden.mp4")
        })
        .await
        .unwrap()
        .unwrap_err()
        .to_string()
        .to_ascii_lowercase();
        assert!(err_403.contains("access denied"), "got: {err_403}");

        let s3_c = s3.clone();
        let err_rel_404 =
            tokio::task::spawn_blocking(move || s3_c.validate_readable_path("uploads/missing.mp4"))
                .await
                .unwrap()
                .unwrap_err()
                .to_string()
                .to_ascii_lowercase();
        assert!(
            err_rel_404.contains("local lookup failed")
                && err_rel_404.contains("s3 fallback failed")
                && err_rel_404.contains("404")
                && err_rel_404.contains("not found"),
            "got: {err_rel_404}"
        );

        let s3_c = s3.clone();
        let err_rel_403 = tokio::task::spawn_blocking(move || {
            s3_c.validate_readable_path("uploads/forbidden.mp4")
        })
        .await
        .unwrap()
        .unwrap_err()
        .to_string()
        .to_ascii_lowercase();
        assert!(
            err_rel_403.contains("local lookup failed")
                && err_rel_403.contains("s3 fallback failed")
                && err_rel_403.contains("access denied"),
            "got: {err_rel_403}"
        );

        // 5) First failure aborts remaining pending HEAD requests
        head_count.store(0, Ordering::SeqCst);
        slow_abort_mode.store(true, Ordering::SeqCst);
        let batch: Vec<String> = (0..12)
            .map(|i| format!("s3://solaris-media/studio/uploads/abort_{i}.mp4"))
            .collect();
        let s3_c = s3.clone();
        let abort_err = tokio::task::spawn_blocking(move || s3_c.validate_readable_paths(&batch))
            .await
            .unwrap()
            .unwrap_err();
        assert!(abort_err.to_string().contains("404"));
        let started_heads = head_count.load(Ordering::SeqCst);
        assert!(
            started_heads < 12,
            "expected remaining HEAD tasks to abort after first 404, but {started_heads}/12 started"
        );

        server_task.abort();
        let _ = fs::remove_dir_all(&base);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn benchmark_validate_readable_paths_vs_resolve_readable_path() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Instant;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let payload = Arc::new(vec![0x5Au8; 1024 * 1024]); // 1 MiB
        let get_count = Arc::new(AtomicUsize::new(0));
        let head_count = Arc::new(AtomicUsize::new(0));
        let bytes_transferred = Arc::new(AtomicUsize::new(0));

        let payload_bg = payload.clone();
        let get_bg = get_count.clone();
        let head_bg = head_count.clone();
        let bytes_bg = bytes_transferred.clone();

        let server_task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let payload_c = payload_bg.clone();
                let get_c = get_bg.clone();
                let head_c = head_bg.clone();
                let bytes_c = bytes_bg.clone();
                tokio::spawn(async move {
                    let Some((method, path, _body)) = read_mock_http_request(&mut sock).await
                    else {
                        return;
                    };
                    if path.starts_with("/solaris-media/studio/uploads/bench_") {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        if method == "GET" {
                            get_c.fetch_add(1, Ordering::SeqCst);
                            bytes_c.fetch_add(payload_c.len(), Ordering::SeqCst);
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                payload_c.len()
                            );
                            let _ = sock.write_all(hdr.as_bytes()).await;
                            let _ = sock.write_all(&payload_c).await;
                        } else if method == "HEAD" {
                            head_c.fetch_add(1, Ordering::SeqCst);
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                payload_c.len()
                            );
                            let _ = sock.write_all(hdr.as_bytes()).await;
                        }
                    } else {
                        let _ = sock
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });

        // 16 paths: 12 unique uncached 1 MiB S3 objects + 4 duplicates
        let mut paths: Vec<String> = (0..12)
            .map(|i| format!("s3://solaris-media/studio/uploads/bench_{i}.bin"))
            .collect();
        for i in 0..4 {
            paths.push(format!("s3://solaris-media/studio/uploads/bench_{i}.bin"));
        }
        assert_eq!(paths.len(), 16);

        // Baseline: sequential resolve_readable_path
        let temp_base =
            std::env::temp_dir().join(format!("solaris_s3_bench_base_{}", Uuid::new_v4()));
        let _ = fs::remove_dir_all(&temp_base);
        let mut cfg = sample_config(Some(format!("http://{addr}")));
        cfg.multipart_concurrency = 4;
        let s3_base = S3Storage::new(cfg.clone(), &temp_base, false);
        let paths_base = paths.clone();
        let t0 = Instant::now();
        tokio::task::spawn_blocking(move || {
            for p in &paths_base {
                s3_base.resolve_readable_path(p).unwrap();
            }
        })
        .await
        .unwrap();
        let baseline_elapsed = t0.elapsed();
        let baseline_gets = get_count.swap(0, Ordering::SeqCst);
        let baseline_heads = head_count.swap(0, Ordering::SeqCst);
        let baseline_bytes = bytes_transferred.swap(0, Ordering::SeqCst);
        let mut baseline_cache_files = Vec::new();
        collect_cache_files(&temp_base.join(".s3-cache"), &mut baseline_cache_files);

        assert_eq!(baseline_gets, 12);
        assert_eq!(baseline_heads, 0);
        assert_eq!(baseline_bytes, 12 * 1024 * 1024);
        assert_eq!(baseline_cache_files.len(), 12);

        // Post-fix: batched validate_readable_paths with bounded concurrent HEAD (concurrency=4)
        let temp_post =
            std::env::temp_dir().join(format!("solaris_s3_bench_post_{}", Uuid::new_v4()));
        let _ = fs::remove_dir_all(&temp_post);
        let s3_post = S3Storage::new(cfg, &temp_post, false);
        let paths_post = paths.clone();
        let t1 = Instant::now();
        tokio::task::spawn_blocking(move || s3_post.validate_readable_paths(&paths_post))
            .await
            .unwrap()
            .unwrap();
        let postfix_elapsed = t1.elapsed();
        let postfix_gets = get_count.load(Ordering::SeqCst);
        let postfix_heads = head_count.load(Ordering::SeqCst);
        let postfix_bytes = bytes_transferred.load(Ordering::SeqCst);
        let mut postfix_cache_files = Vec::new();
        collect_cache_files(&temp_post.join(".s3-cache"), &mut postfix_cache_files);

        let speedup = baseline_elapsed.as_secs_f64() / postfix_elapsed.as_secs_f64().max(1e-6);
        eprintln!(
            "S3 validation benchmark (16 paths, 12 unique 1 MiB objects, 20ms latency, concurrency=4): \
             baseline resolve_readable_path={baseline_elapsed:?} (GET={baseline_gets}, bytes={baseline_bytes}, cache_files={}), \
             post-fix validate_readable_paths={postfix_elapsed:?} (GET={postfix_gets}, HEAD={postfix_heads}, bytes={postfix_bytes}, cache_files={}), \
             speedup={speedup:.2}x",
            baseline_cache_files.len(),
            postfix_cache_files.len()
        );

        assert_eq!(postfix_gets, 0, "validate_readable_paths must issue 0 GETs");
        assert_eq!(
            postfix_heads, 12,
            "validate_readable_paths must deduplicate 16 paths to 12 HEADs"
        );
        assert_eq!(
            postfix_bytes, 0,
            "validate_readable_paths must transfer 0 body bytes"
        );
        assert_eq!(
            postfix_cache_files.len(),
            0,
            "validate_readable_paths must create 0 .s3-cache files"
        );
        assert!(
            !temp_post.join(".s3-cache").exists(),
            ".s3-cache directory must not be created during validation"
        );
        assert!(
            speedup >= 2.0,
            "expected at least 2.0x speedup over sequential resolve_readable_path, got {speedup:.2}x (baseline={baseline_elapsed:?}, postfix={postfix_elapsed:?})"
        );

        server_task.abort();
        let _ = fs::remove_dir_all(&temp_base);
        let _ = fs::remove_dir_all(&temp_post);
    }

    fn duration_percentile(samples: &[Duration], pct: f64) -> Duration {
        assert!(!samples.is_empty());
        let mut sorted = samples.to_vec();
        sorted.sort();
        let idx = ((pct / 100.0) * (sorted.len().saturating_sub(1) as f64)).ceil() as usize;
        sorted[idx.min(sorted.len() - 1)]
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn resolve_readable_path_returns_before_slow_background_eviction_finishes_and_evicts_over_budget()
     {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Condvar, mpsc};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let new_payload = Arc::new(vec![0xABu8; 16 * 1024]);
        let small_payload = Arc::new(vec![0xCDu8; 1024]);
        let new_bg = Arc::clone(&new_payload);
        let small_bg = Arc::clone(&small_payload);

        let server_task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let new_c = Arc::clone(&new_bg);
                let small_c = Arc::clone(&small_bg);
                tokio::spawn(async move {
                    let Some((method, path, _body)) = read_mock_http_request(&mut sock).await
                    else {
                        return;
                    };
                    if method == "GET" && path == "/solaris-media/studio/uploads/clip_new.bin" {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            new_c.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&new_c).await;
                    } else if method == "GET"
                        && path == "/solaris-media/studio/uploads/clip_small.bin"
                    {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            small_c.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&small_c).await;
                    } else {
                        let _ = sock
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });

        let temp = std::env::temp_dir().join(format!("solaris_s3_bg_evict_{}", Uuid::new_v4()));
        let _ = fs::remove_dir_all(&temp);
        let cache_dir = temp.join(".s3-cache/studio/uploads");
        fs::create_dir_all(&cache_dir).unwrap();

        // Pre-populate 200 KiB of older cached files (10 x 20 KiB)
        let now = SystemTime::now();
        for i in 0..10u64 {
            let p = cache_dir.join(format!("old_{i:02}.bin"));
            fs::write(&p, vec![i as u8; 20 * 1024]).unwrap();
            let old_mtime = now - Duration::from_secs(600 - i * 10);
            fs::OpenOptions::new()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(old_mtime)
                .unwrap();
        }

        let max_bytes: u64 = 64 * 1024;
        let cfg = sample_config(Some(format!("http://{addr}")));
        let s3 = S3Storage::new(cfg, &temp, false).with_cache_max_bytes_for_test(max_bytes);

        let scan_count = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let (started_tx, started_rx) = mpsc::sync_channel::<()>(4);

        let scan_count_hook = Arc::clone(&scan_count);
        let gate_hook = Arc::clone(&gate);
        s3.set_eviction_before_scan_hook(Some(Arc::new(move || {
            scan_count_hook.fetch_add(1, Ordering::SeqCst);
            let _ = started_tx.try_send(());
            let (lock, cvar) = &*gate_hook;
            let mut released = lock.lock().unwrap();
            while !*released {
                let (guard, timeout) = cvar.wait_timeout(released, Duration::from_secs(5)).unwrap();
                released = guard;
                if timeout.timed_out() {
                    break;
                }
            }
        })));

        // Resolve cache miss: MUST return while the slow eviction hook is still blocked on `gate`
        let s3_miss = s3.clone();
        let resolved_new = tokio::task::spawn_blocking(move || {
            s3_miss.resolve_readable_path("s3://solaris-media/studio/uploads/clip_new.bin")
        })
        .await
        .unwrap()
        .expect("cache miss should succeed without waiting for slow eviction");
        assert_eq!(fs::read(&resolved_new).unwrap(), *new_payload);

        // Confirm the background eviction worker entered the hook and is still blocked
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("background eviction worker should have started");
        assert!(
            s3.eviction_running.load(Ordering::SeqCst),
            "background eviction should still be running after resolve_readable_path returned"
        );
        assert!(
            !*gate.0.lock().unwrap(),
            "resolve_readable_path returned before gate was released"
        );

        // Release gate and wait for background eviction to finish
        {
            let (lock, cvar) = &*gate;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while (s3.eviction_running.load(Ordering::SeqCst)
            || s3.eviction_dirty.load(Ordering::SeqCst))
            && std::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(!s3.eviction_running.load(Ordering::SeqCst));
        assert!(!s3.eviction_dirty.load(Ordering::SeqCst));

        // Verify .s3-cache/ is now under max_bytes and counter reconciled from disk
        let mut remaining = Vec::new();
        collect_cache_files(&temp.join(".s3-cache"), &mut remaining);
        let disk_bytes: u64 = remaining.iter().map(|(_, len, _)| *len).sum();
        assert!(
            disk_bytes <= max_bytes,
            "expected .s3-cache/ ({disk_bytes} bytes) to be evicted under {max_bytes} bytes"
        );
        assert!(
            resolved_new.exists(),
            "newly downloaded object should be retained by LRU eviction"
        );
        assert!(s3.cache_bytes_initialized.load(Ordering::SeqCst));
        assert_eq!(s3.cache_bytes.load(Ordering::SeqCst), disk_bytes);

        // Next cache miss stays under budget (disk_bytes <= 56 KiB, +1 KiB <= 64 KiB) -> must skip walking .s3-cache/
        let scans_before_small = scan_count.load(Ordering::SeqCst);
        let s3_small = s3.clone();
        let resolved_small = tokio::task::spawn_blocking(move || {
            s3_small.resolve_readable_path("s3://solaris-media/studio/uploads/clip_small.bin")
        })
        .await
        .unwrap()
        .expect("under-budget cache miss should succeed");
        assert_eq!(fs::read(&resolved_small).unwrap(), *small_payload);
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert_eq!(
            scan_count.load(Ordering::SeqCst),
            scans_before_small,
            "under-budget cache miss must skip walking .s3-cache/"
        );
        assert_eq!(
            s3.cache_bytes.load(Ordering::SeqCst),
            disk_bytes + small_payload.len() as u64
        );

        // Invalidating cached object decrements the tracked byte counter
        s3.invalidate_cached_object("studio/uploads/clip_small.bin");
        assert!(!resolved_small.exists());
        assert_eq!(s3.cache_bytes.load(Ordering::SeqCst), disk_bytes);

        server_task.abort();
        let _ = fs::remove_dir_all(&temp);
    }

    async fn read_mock_http_request_with_headers(
        sock: &mut tokio::net::TcpStream,
    ) -> Option<(String, String, HashMap<String, String>, Vec<u8>)> {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 8192];
        let header_end;
        loop {
            let n = sock.read(&mut tmp).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                header_end = pos + 4;
                break;
            }
        }
        let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let mut lines = head.lines();
        let req_line = lines.next().unwrap_or("");
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let path = parts.next().unwrap_or("").to_string();
        let mut headers = HashMap::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        let content_len: usize = headers
            .get("content-length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        while buf.len() < header_end + content_len {
            let n = sock.read(&mut tmp).await.ok()?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        let body = buf[header_end..(header_end + content_len).min(buf.len())].to_vec();
        Some((method, path, headers, body))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_get_and_head_stay_responsive_during_multipart_chunk_hashing() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Instant;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let verified_parts = Arc::new(AtomicUsize::new(0));
        let verified_bg = Arc::clone(&verified_parts);

        let server_task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let verified_c = Arc::clone(&verified_bg);
                tokio::spawn(async move {
                    let Some((method, path, headers, body)) =
                        read_mock_http_request_with_headers(&mut sock).await
                    else {
                        return;
                    };
                    if method == "POST" && path.contains("?uploads") {
                        let xml = "<InitiateMultipartUploadResult><UploadId>up-resp</UploadId></InitiateMultipartUploadResult>";
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            xml.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(xml.as_bytes()).await;
                    } else if method == "PUT" && path.contains("uploadId=up-resp") {
                        let part_num = extract_query_param(&path, "partNumber")
                            .unwrap_or_else(|| "0".to_string());
                        let expected_hash = sha256_hex(&body);
                        let header_hash = headers
                            .get("x-amz-content-sha256")
                            .map(String::as_str)
                            .unwrap_or("");
                        if header_hash == expected_hash {
                            verified_c.fetch_add(1, Ordering::SeqCst);
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nETag: \"etag-{part_num}\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            );
                            let _ = sock.write_all(resp.as_bytes()).await;
                        } else {
                            let _ = sock
                                .write_all(
                                    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 13\r\nConnection: close\r\n\r\nhash mismatch",
                                )
                                .await;
                        }
                    } else if method == "POST" && path.contains("uploadId=up-resp") {
                        let xml = "<CompleteMultipartUploadResult><ETag>\"done\"</ETag></CompleteMultipartUploadResult>";
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            xml.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(xml.as_bytes()).await;
                    } else if method == "HEAD" && path == "/solaris-media/studio/uploads/probe.bin"
                    {
                        let _ = sock
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 4096\r\nConnection: close\r\n\r\n",
                            )
                            .await;
                    } else if method == "GET"
                        && path.starts_with("/solaris-media/studio/uploads/probe_get_")
                    {
                        let payload = vec![0x33u8; 4096];
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&payload).await;
                    } else {
                        let _ = sock
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });

        let temp = std::env::temp_dir().join(format!("solaris_s3_mp_resp_{}", Uuid::new_v4()));
        fs::create_dir_all(&temp).unwrap();
        let mut cfg = sample_config(Some(format!("http://{addr}")));
        cfg.multipart_concurrency = 4;
        let s3 = S3Storage::new(cfg.clone(), &temp, false);
        let (url, host, uri) = s3.build_object_url("studio/uploads/large.bin").unwrap();

        // 4 parts x 8 MiB = 32 MiB file
        let part_size = 8 * 1024 * 1024;
        let big_file = temp.join("large.bin");
        fs::write(&big_file, vec![0x5Au8; part_size * 4]).unwrap();

        let upload_client = s3.http_client.clone();
        let upload_cfg = cfg.clone();
        let upload_path = big_file.clone();
        let upload_handle = tokio::task::spawn_blocking(move || {
            run_blocking_http(move || async move {
                put_file_multipart_async(
                    &upload_client,
                    &upload_cfg,
                    &url,
                    &host,
                    &uri,
                    &upload_path,
                    part_size,
                )
                .await
            })
        });

        // Concurrently fire HEAD and GET probes through shared_s3_runtime while multipart hashing runs
        let mut probe_set: JoinSet<Result<(&'static str, Duration), MediaError>> = JoinSet::new();
        for i in 0..8 {
            let s3_head = s3.clone();
            probe_set.spawn_blocking(move || {
                let t0 = Instant::now();
                s3_head.validate_readable_path("s3://solaris-media/studio/uploads/probe.bin")?;
                Ok(("HEAD", t0.elapsed()))
            });
            let s3_get = s3.clone();
            probe_set.spawn_blocking(move || {
                let t0 = Instant::now();
                let uri = format!("s3://solaris-media/studio/uploads/probe_get_{i}.bin");
                let path = s3_get.resolve_readable_path(&uri)?;
                assert_eq!(fs::metadata(path).unwrap().len(), 4096);
                Ok(("GET", t0.elapsed()))
            });
        }

        let mut head_latencies = Vec::new();
        let mut get_latencies = Vec::new();
        while let Some(joined) = probe_set.join_next().await {
            let (kind, elapsed) = joined.unwrap().expect("concurrent probe should succeed");
            if kind == "HEAD" {
                head_latencies.push(elapsed);
            } else {
                get_latencies.push(elapsed);
            }
        }

        upload_handle
            .await
            .unwrap()
            .expect("multipart upload should succeed");
        assert_eq!(
            verified_parts.load(Ordering::SeqCst),
            4,
            "all 4 multipart chunks must carry valid SigV4 SHA-256 payload hashes"
        );

        let head_p95 = duration_percentile(&head_latencies, 95.0);
        let get_p95 = duration_percentile(&get_latencies, 95.0);
        assert!(
            head_p95 < Duration::from_millis(500),
            "expected concurrent HEAD p95 < 500ms during multipart hashing, got {head_p95:?}"
        );
        assert!(
            get_p95 < Duration::from_millis(500),
            "expected concurrent GET p95 < 500ms during multipart hashing, got {get_p95:?}"
        );

        let settle_deadline = Instant::now() + Duration::from_secs(2);
        while (s3.eviction_running.load(Ordering::SeqCst)
            || s3.eviction_dirty.load(Ordering::SeqCst))
            && Instant::now() < settle_deadline
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        server_task.abort();
        let _ = fs::remove_dir_all(&temp);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn benchmark_background_eviction_and_multipart_hashing_offload() {
        use std::sync::atomic::Ordering;
        use std::time::Instant;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server_task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let Some((method, path, _body)) = read_mock_http_request(&mut sock).await
                    else {
                        return;
                    };
                    if method == "POST" && path.contains("?uploads") {
                        let xml = "<InitiateMultipartUploadResult><UploadId>up-bench-offload</UploadId></InitiateMultipartUploadResult>";
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            xml.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(xml.as_bytes()).await;
                    } else if method == "PUT" && path.contains("uploadId=up-bench-offload") {
                        let part_num = extract_query_param(&path, "partNumber")
                            .unwrap_or_else(|| "0".to_string());
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nETag: \"etag-{part_num}\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else if method == "POST" && path.contains("uploadId=up-bench-offload") {
                        let xml = "<CompleteMultipartUploadResult><ETag>\"done\"</ETag></CompleteMultipartUploadResult>";
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            xml.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(xml.as_bytes()).await;
                    } else if method == "GET"
                        && path.starts_with("/solaris-media/studio/uploads/miss_")
                    {
                        let payload = vec![0x42u8; 1024];
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&payload).await;
                    } else if method == "HEAD"
                        && path == "/solaris-media/studio/uploads/head_probe.bin"
                    {
                        let _ = sock
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 1024\r\nConnection: close\r\n\r\n",
                            )
                            .await;
                    } else {
                        let _ = sock
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });

        let populate_cache = |root: &Path| {
            let cache_base = root.join(".s3-cache/studio/prepopulated");
            for dir_idx in 0..25 {
                let sub = cache_base.join(format!("bucket_{dir_idx:02}"));
                fs::create_dir_all(&sub).unwrap();
                for file_idx in 0..100 {
                    fs::write(sub.join(format!("item_{file_idx:03}.bin")), [0x11u8; 512]).unwrap();
                }
            }
        };

        // --- Part A: Cache-miss latency with 2,500 populated files in .s3-cache/ ---
        let temp_before =
            std::env::temp_dir().join(format!("solaris_s3_evict_bench_before_{}", Uuid::new_v4()));
        let temp_after =
            std::env::temp_dir().join(format!("solaris_s3_evict_bench_after_{}", Uuid::new_v4()));
        let _ = fs::remove_dir_all(&temp_before);
        let _ = fs::remove_dir_all(&temp_after);
        populate_cache(&temp_before);
        populate_cache(&temp_after);

        let mut cfg = sample_config(Some(format!("http://{addr}")));
        cfg.multipart_concurrency = 4;

        // Baseline: synchronous evict_cache_dir_lru on every cache miss (pre-fix behavior)
        let s3_before = S3Storage::new(cfg.clone(), &temp_before, false);
        s3_before
            .cache_bytes_initialized
            .store(true, Ordering::SeqCst);
        let before_cache_dir = temp_before.join(".s3-cache");
        let before_miss_latencies = tokio::task::spawn_blocking(move || {
            let mut latencies = Vec::with_capacity(20);
            for i in 0..20 {
                let uri = format!("s3://solaris-media/studio/uploads/miss_{i}.bin");
                let t0 = Instant::now();
                s3_before.resolve_readable_path(&uri).unwrap();
                evict_cache_dir_lru(&before_cache_dir, DEFAULT_S3_CACHE_MAX_BYTES);
                latencies.push(t0.elapsed());
            }
            latencies
        })
        .await
        .unwrap();

        // Post-fix: background coalesced eviction gated by lazily initialized atomic byte counter
        let s3_after = S3Storage::new(cfg.clone(), &temp_after, false);
        let s3_after_wait = s3_after.clone();
        let after_miss_latencies = tokio::task::spawn_blocking(move || {
            let mut latencies = Vec::with_capacity(20);
            for i in 0..20 {
                let uri = format!("s3://solaris-media/studio/uploads/miss_{i}.bin");
                let t0 = Instant::now();
                s3_after.resolve_readable_path(&uri).unwrap();
                latencies.push(t0.elapsed());
            }
            latencies
        })
        .await
        .unwrap();

        let settle_deadline = Instant::now() + Duration::from_secs(5);
        while (s3_after_wait.eviction_running.load(Ordering::SeqCst)
            || s3_after_wait.eviction_dirty.load(Ordering::SeqCst))
            && Instant::now() < settle_deadline
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let before_miss_p50 = duration_percentile(&before_miss_latencies, 50.0);
        let before_miss_p95 = duration_percentile(&before_miss_latencies, 95.0);
        let after_miss_p50 = duration_percentile(&after_miss_latencies, 50.0);
        let after_miss_p95 = duration_percentile(&after_miss_latencies, 95.0);
        let miss_p95_speedup =
            before_miss_p95.as_secs_f64() / after_miss_p95.as_secs_f64().max(1e-6);
        eprintln!(
            "S3 cache-miss benchmark (2,500 files in .s3-cache/, 20 misses): \
             before p50={before_miss_p50:?} p95={before_miss_p95:?}, \
             after p50={after_miss_p50:?} p95={after_miss_p95:?}, \
             p95 speedup={miss_p95_speedup:.2}x"
        );
        assert!(
            after_miss_p95 < before_miss_p95,
            "expected post-fix cache-miss p95 ({after_miss_p95:?}) to beat synchronous baseline ({before_miss_p95:?})"
        );

        // --- Part B: Concurrent HEAD latency on shared_s3_runtime during multipart upload ---
        let mp_part_size = MULTIPART_PART_SIZE_BYTES;
        let mp_parts_count = 4usize;
        let mp_file = temp_after.join("multipart_64mib.bin");
        fs::write(&mp_file, vec![0x77u8; mp_part_size * mp_parts_count]).unwrap();

        let s3_mp = S3Storage::new(cfg.clone(), &temp_after, false);
        let (mp_url, mp_host, mp_uri) = s3_mp
            .build_object_url("studio/uploads/multipart_64mib.bin")
            .unwrap();

        // Baseline: inline synchronous sha256_hex on shared_s3_runtime's 2 worker threads
        let rt = shared_s3_runtime().unwrap();
        let baseline_barrier = Arc::new(tokio::sync::Barrier::new(mp_parts_count + 1));
        let mut baseline_hash_handles = Vec::with_capacity(mp_parts_count);
        for _ in 0..mp_parts_count {
            let b = Arc::clone(&baseline_barrier);
            baseline_hash_handles.push(rt.spawn(async move {
                let buf = vec![0x77u8; mp_part_size];
                b.wait().await;
                // Simulate 2 consecutive 16 MiB inline hashes per task on the 2-thread runtime
                let _ = sha256_hex(&buf);
                let _ = sha256_hex(&buf);
            }));
        }
        baseline_barrier.wait().await;
        let mut before_head_set: JoinSet<Duration> = JoinSet::new();
        for _ in 0..16 {
            let s3_h = s3_mp.clone();
            before_head_set.spawn_blocking(move || {
                let t0 = Instant::now();
                s3_h.validate_readable_path("s3://solaris-media/studio/uploads/head_probe.bin")
                    .unwrap();
                t0.elapsed()
            });
        }
        let mut before_head_latencies = Vec::with_capacity(16);
        while let Some(res) = before_head_set.join_next().await {
            before_head_latencies.push(res.unwrap());
        }
        for h in baseline_hash_handles {
            h.await.unwrap();
        }

        // Post-fix: actual put_file_multipart_async with spawn_blocking SHA-256 offload
        let upload_client = s3_mp.http_client.clone();
        let upload_cfg = cfg.clone();
        let upload_path = mp_file.clone();
        let upload_handle = tokio::task::spawn_blocking(move || {
            run_blocking_http(move || async move {
                put_file_multipart_async(
                    &upload_client,
                    &upload_cfg,
                    &mp_url,
                    &mp_host,
                    &mp_uri,
                    &upload_path,
                    mp_part_size,
                )
                .await
            })
        });
        let mut after_head_set: JoinSet<Duration> = JoinSet::new();
        for _ in 0..16 {
            let s3_h = s3_mp.clone();
            after_head_set.spawn_blocking(move || {
                let t0 = Instant::now();
                s3_h.validate_readable_path("s3://solaris-media/studio/uploads/head_probe.bin")
                    .unwrap();
                t0.elapsed()
            });
        }
        let mut after_head_latencies = Vec::with_capacity(16);
        while let Some(res) = after_head_set.join_next().await {
            after_head_latencies.push(res.unwrap());
        }
        upload_handle.await.unwrap().unwrap();

        let before_head_p50 = duration_percentile(&before_head_latencies, 50.0);
        let before_head_p95 = duration_percentile(&before_head_latencies, 95.0);
        let after_head_p50 = duration_percentile(&after_head_latencies, 50.0);
        let after_head_p95 = duration_percentile(&after_head_latencies, 95.0);
        let head_p95_speedup =
            before_head_p95.as_secs_f64() / after_head_p95.as_secs_f64().max(1e-6);
        eprintln!(
            "S3 concurrent HEAD during multipart upload benchmark (4x16 MiB parts, 16 HEADs): \
             before (inline SHA-256) p50={before_head_p50:?} p95={before_head_p95:?}, \
             after (spawn_blocking SHA-256) p50={after_head_p50:?} p95={after_head_p95:?}, \
             p95 speedup={head_p95_speedup:.2}x"
        );
        assert!(
            after_head_p95 < before_head_p95,
            "expected offloaded HEAD p95 ({after_head_p95:?}) to beat inline-hashing baseline ({before_head_p95:?})"
        );

        server_task.abort();
        let _ = fs::remove_dir_all(&temp_before);
        let _ = fs::remove_dir_all(&temp_after);
    }
}
