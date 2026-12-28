use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use serde::Serialize;
use solaris_server::{EmbeddedServerHandle, ServerConfig, spawn_embedded_handle};
use tauri::{Manager, RunEvent, WebviewWindowBuilder};
use tracing_subscriber::EnvFilter;
use uuid::Uuid;

const KEYCHAIN_SERVICE: &str = "dev.solaris.studio";
const KEYCHAIN_OPENROUTER_USER: &str = "openrouter_api_key";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct EngineConnectionInfo {
    pub url: String,
    pub token: String,
    pub desktop_keychain_available: bool,
}

struct StartupReadinessInner {
    outcome: Option<Result<EngineConnectionInfo, String>>,
    wakers: Vec<Waker>,
}

#[derive(Clone)]
struct StartupReadiness {
    inner: Arc<Mutex<StartupReadinessInner>>,
}

struct StartupReadinessSender {
    readiness: StartupReadiness,
    resolved: bool,
}

struct StartupReadinessFuture {
    inner: Arc<Mutex<StartupReadinessInner>>,
}

impl StartupReadiness {
    fn channel() -> (StartupReadinessSender, Self) {
        let readiness = Self {
            inner: Arc::new(Mutex::new(StartupReadinessInner {
                outcome: None,
                wakers: Vec::new(),
            })),
        };
        let sender = StartupReadinessSender {
            readiness: readiness.clone(),
            resolved: false,
        };
        (sender, readiness)
    }

    fn resolve(&self, outcome: Result<EngineConnectionInfo, String>) {
        let wakers = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.outcome.is_some() {
                return;
            }
            guard.outcome = Some(outcome);
            std::mem::take(&mut guard.wakers)
        };
        for waker in wakers {
            waker.wake();
        }
    }

    fn wait(&self) -> StartupReadinessFuture {
        StartupReadinessFuture {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl StartupReadinessSender {
    fn resolve(mut self, outcome: Result<EngineConnectionInfo, String>) {
        self.resolved = true;
        self.readiness.resolve(outcome);
    }
}

impl Drop for StartupReadinessSender {
    fn drop(&mut self) {
        if !self.resolved {
            self.readiness.resolve(Err(
                "embedded server startup failed before completing".to_string()
            ));
        }
    }
}

impl Future for StartupReadinessFuture {
    type Output = Result<EngineConnectionInfo, String>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(outcome) = &guard.outcome {
            return Poll::Ready(outcome.clone());
        }
        if !guard.wakers.iter().any(|w| w.will_wake(cx.waker())) {
            guard.wakers.push(cx.waker().clone());
        }
        Poll::Pending
    }
}

enum ServerLifecycle {
    Starting,
    Running(EmbeddedServerHandle),
    Exiting,
}

struct DesktopServerState {
    workspace_dir: Arc<Mutex<PathBuf>>,
    lifecycle: Arc<Mutex<ServerLifecycle>>,
    readiness: StartupReadiness,
    startup_task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    selected_export_dir: Mutex<Option<PathBuf>>,
}

fn load_keychain_openrouter_key() -> Option<String> {
    let entry = keyring::Entry::new(KEYCHAIN_SERVICE, KEYCHAIN_OPENROUTER_USER).ok()?;
    entry
        .get_password()
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[tauri::command]
async fn get_engine_connection(
    state: tauri::State<'_, DesktopServerState>,
) -> Result<EngineConnectionInfo, String> {
    state.readiness.wait().await
}

#[tauri::command]
async fn save_openrouter_key(api_key: String) -> Result<(), String> {
    let trimmed = api_key.trim().to_string();
    if trimmed.is_empty() {
        return Err("OpenRouter API key cannot be empty".to_string());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let entry = keyring::Entry::new(KEYCHAIN_SERVICE, KEYCHAIN_OPENROUTER_USER)
            .map_err(|e| format!("failed to access OS keychain: {e}"))?;
        entry
            .set_password(&trimmed)
            .map_err(|e| format!("failed to store key in OS keychain: {e}"))
    })
    .await
    .map_err(|e| format!("failed to store key in OS keychain: {e}"))?
}

#[tauri::command]
async fn delete_openrouter_key() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(|| {
        let entry = keyring::Entry::new(KEYCHAIN_SERVICE, KEYCHAIN_OPENROUTER_USER)
            .map_err(|e| format!("failed to access OS keychain: {e}"))?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(format!("failed to delete key from OS keychain: {e}")),
        }
    })
    .await
    .map_err(|e| format!("failed to delete key from OS keychain: {e}"))?
}

fn sanitize_download_filename(raw: &str) -> String {
    let base = Path::new(raw)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("solaris-export.mp4");
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(128)
        .collect();
    let trimmed = cleaned.trim_start_matches('.');
    if trimmed.is_empty() {
        "solaris-export.mp4".to_string()
    } else {
        trimmed.to_string()
    }
}

#[tauri::command]
async fn pick_export_folder(
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopServerState>,
) -> Result<Option<String>, String> {
    let selected = state
        .selected_export_dir
        .lock()
        .ok()
        .and_then(|g| g.clone());
    let starting_dir = match selected {
        Some(dir) => tauri::async_runtime::spawn_blocking(move || dir.is_dir().then_some(dir))
            .await
            .ok()
            .flatten(),
        None => None,
    }
    .or_else(|| app.path().download_dir().ok())
    .or_else(|| app.path().desktop_dir().ok());

    let mut dialog = rfd::AsyncFileDialog::new().set_title("Choose Solaris Export Folder");
    if let Some(dir) = starting_dir {
        dialog = dialog.set_directory(dir);
    }

    let Some(handle) = dialog.pick_folder().await else {
        return Ok(None);
    };
    let chosen = handle.path().to_path_buf();
    let canon = tauri::async_runtime::spawn_blocking(move || {
        let canon = std::fs::canonicalize(&chosen)
            .map_err(|e| format!("selected export folder is not accessible: {e}"))?;
        if !canon.is_dir() {
            return Err("selected path is not a folder".to_string());
        }
        Ok(canon)
    })
    .await
    .map_err(|e| format!("selected export folder is not accessible: {e}"))??;

    if let Ok(mut guard) = state.selected_export_dir.lock() {
        *guard = Some(canon.clone());
    }
    Ok(Some(canon.to_string_lossy().to_string()))
}

fn save_export_file_blocking(
    workspace_dir: PathBuf,
    selected_dir: Option<PathBuf>,
    fallback_dir: impl FnOnce() -> Result<PathBuf, String>,
    output_path: String,
    suggested_name: Option<String>,
    target_dir: Option<String>,
) -> Result<String, String> {
    use std::fs::OpenOptions;
    use std::io::ErrorKind;

    let exports_root = workspace_dir.join("exports");

    let target_dir = match target_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(requested) => {
            let canon_req = std::fs::canonicalize(requested)
                .map_err(|e| format!("selected export folder unavailable: {e}"))?;
            let authorized = selected_dir
                .as_ref()
                .is_some_and(|allowed| allowed == &canon_req);
            if !authorized || !canon_req.is_dir() {
                return Err(
                    "requested export folder must be chosen via the folder picker".to_string(),
                );
            }
            canon_req
        }
        None => match selected_dir.filter(|p| p.is_dir()) {
            Some(dir) => dir,
            None => fallback_dir()?,
        },
    };

    let canon_exports = std::fs::canonicalize(&exports_root)
        .map_err(|e| format!("exports directory unavailable: {e}"))?;
    let raw_src = PathBuf::from(&output_path);
    let src_candidate = if raw_src.is_absolute() {
        raw_src
    } else {
        let joined = workspace_dir.join(&raw_src);
        if joined.exists() { joined } else { raw_src }
    };
    let canon_src = std::fs::canonicalize(&src_candidate)
        .map_err(|e| format!("export output not found: {e}"))?;
    if !canon_src.starts_with(&canon_exports) || !canon_src.is_file() {
        return Err("requested export path is outside the workspace exports directory".to_string());
    }

    std::fs::create_dir_all(&target_dir)
        .map_err(|e| format!("failed to prepare export folder: {e}"))?;

    let raw_name = suggested_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| canon_src.file_name().and_then(|n| n.to_str()))
        .unwrap_or("solaris-export.mp4");
    let safe_name = sanitize_download_filename(raw_name);

    let stem = Path::new(&safe_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("solaris-export");
    let ext = Path::new(&safe_name).extension().and_then(|e| e.to_str());

    let mut dest = target_dir.join(&safe_name);
    let mut dest_file = None;
    for counter in 0u32..1000 {
        let candidate = if counter == 0 {
            target_dir.join(&safe_name)
        } else {
            let name = match ext {
                Some(e) => format!("{stem}-{counter}.{e}"),
                None => format!("{stem}-{counter}"),
            };
            target_dir.join(name)
        };
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => {
                dest = candidate;
                dest_file = Some(f);
                break;
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!(
                    "failed to create export file '{}': {e}",
                    candidate.display()
                ));
            }
        }
    }

    let mut out_file = match dest_file {
        Some(f) => f,
        None => {
            let short_id = &Uuid::new_v4().simple().to_string()[..8];
            let fallback_name = match ext {
                Some(e) => format!("{stem}-{short_id}.{e}"),
                None => format!("{stem}-{short_id}"),
            };
            dest = target_dir.join(fallback_name);
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&dest)
                .map_err(|e| {
                    format!(
                        "failed to create unique export file '{}': {e}",
                        dest.display()
                    )
                })?
        }
    };

    let mut src_file = std::fs::File::open(&canon_src)
        .map_err(|e| format!("failed to open export output: {e}"))?;
    if let Err(e) = std::io::copy(&mut src_file, &mut out_file) {
        drop(out_file);
        let _ = std::fs::remove_file(&dest);
        return Err(format!(
            "failed to save export to '{}': {e}",
            dest.display()
        ));
    }

    Ok(dest.to_string_lossy().to_string())
}

#[tauri::command]
async fn save_export_file(
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopServerState>,
    output_path: String,
    suggested_name: Option<String>,
    target_dir: Option<String>,
) -> Result<String, String> {
    let workspace_dir = state
        .workspace_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let selected_dir = state
        .selected_export_dir
        .lock()
        .ok()
        .and_then(|g| g.clone());

    tauri::async_runtime::spawn_blocking(move || {
        save_export_file_blocking(
            workspace_dir,
            selected_dir,
            || {
                app.path()
                    .download_dir()
                    .or_else(|_| app.path().desktop_dir())
                    .map_err(|e| format!("failed to resolve Downloads directory: {e}"))
            },
            output_path,
            suggested_name,
            target_dir,
        )
    })
    .await
    .map_err(|e| format!("export save task failed: {e}"))?
}

async fn boot_embedded_server(
    raw_data_dir: PathBuf,
    session_token: String,
    workspace_dir: Arc<Mutex<PathBuf>>,
    lifecycle: Arc<Mutex<ServerLifecycle>>,
    startup_tx: StartupReadinessSender,
    load_keychain_key: impl FnOnce() -> Option<String> + Send + 'static,
) {
    let prep = tauri::async_runtime::spawn_blocking(move || {
        let _ = std::fs::create_dir_all(&raw_data_dir);
        let data_dir = std::fs::canonicalize(&raw_data_dir).unwrap_or(raw_data_dir);
        let keychain_key = load_keychain_key();
        (data_dir, keychain_key)
    })
    .await;

    let (data_dir, keychain_key) = match prep {
        Ok(res) => res,
        Err(e) => {
            let msg = format!("failed to prepare desktop startup environment: {e}");
            tracing::error!("{msg}");
            startup_tx.resolve(Err(msg));
            return;
        }
    };

    {
        let guard = lifecycle.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*guard, ServerLifecycle::Exiting) {
            startup_tx.resolve(Err("application is exiting".to_string()));
            return;
        }
    }

    {
        let mut guard = workspace_dir.lock().unwrap_or_else(|e| e.into_inner());
        *guard = data_dir.clone();
    }

    let config = ServerConfig {
        host: "127.0.0.1".to_string(),
        port: 0,
        workspace_dir: data_dir,
        allow_external_media_reads: true,
        auth_token: Some(session_token.clone()),
        openrouter_api_key: keychain_key,
        ..ServerConfig::default()
    };

    let (addr, server_handle) = match spawn_embedded_handle(config).await {
        Ok(res) => res,
        Err(e) => {
            let msg = format!("failed to start embedded solaris-server: {e}");
            tracing::error!("{msg}");
            startup_tx.resolve(Err(msg));
            return;
        }
    };

    let orphaned_handle = {
        let mut guard = lifecycle.lock().unwrap_or_else(|e| e.into_inner());
        match *guard {
            ServerLifecycle::Starting => {
                *guard = ServerLifecycle::Running(server_handle);
                None
            }
            ServerLifecycle::Exiting | ServerLifecycle::Running(_) => Some(server_handle),
        }
    };

    if let Some(handle) = orphaned_handle {
        handle.shutdown_with_timeout(Duration::from_secs(3)).await;
        startup_tx.resolve(Err("application is exiting".to_string()));
        return;
    }

    let info = EngineConnectionInfo {
        url: format!("http://{addr}"),
        token: session_token,
        desktop_keychain_available: true,
    };
    tracing::info!("embedded solaris-server listening on {}", info.url);
    startup_tx.resolve(Ok(info));
}

fn shutdown_desktop_server(srv: &DesktopServerState) {
    let running_handle = {
        let mut guard = srv.lifecycle.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::mem::replace(&mut *guard, ServerLifecycle::Exiting);
        match prev {
            ServerLifecycle::Running(handle) => Some(handle),
            ServerLifecycle::Starting | ServerLifecycle::Exiting => None,
        }
    };

    srv.readiness
        .resolve(Err("application is exiting".to_string()));

    let startup_task = srv
        .startup_task
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();

    if let Some(handle) = running_handle {
        tauri::async_runtime::block_on(handle.shutdown_with_timeout(Duration::from_secs(3)));
    } else if let Some(task) = startup_task {
        task.abort();
        let _ = tauri::async_runtime::block_on(task);
    }
}

pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let session_token = Uuid::new_v4().to_string();

    let app = tauri::Builder::default()
        .setup(move |app| {
            let raw_data_dir = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| PathBuf::from(".solaris-data"));

            let (startup_tx, readiness) = StartupReadiness::channel();
            let workspace_dir = Arc::new(Mutex::new(raw_data_dir.clone()));
            let lifecycle = Arc::new(Mutex::new(ServerLifecycle::Starting));

            let startup_task = tauri::async_runtime::spawn(boot_embedded_server(
                raw_data_dir,
                session_token.clone(),
                Arc::clone(&workspace_dir),
                Arc::clone(&lifecycle),
                startup_tx,
                load_keychain_openrouter_key,
            ));

            app.manage(DesktopServerState {
                workspace_dir,
                lifecycle,
                readiness,
                startup_task: Mutex::new(Some(startup_task)),
                selected_export_dir: Mutex::new(None),
            });

            if let Some(window_cfg) = app.config().app.windows.first().cloned() {
                WebviewWindowBuilder::from_config(app.handle(), &window_cfg)?.build()?;
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_engine_connection,
            save_openrouter_key,
            delete_openrouter_key,
            pick_export_folder,
            save_export_file
        ])
        .build(tauri::generate_context!())
        .expect("error while building Solaris desktop");

    app.run(|app_handle, event| {
        if let RunEvent::Exit = event
            && let Some(srv) = app_handle.try_state::<DesktopServerState>()
        {
            shutdown_desktop_server(srv.inner());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_engine_connection_readiness_waits_for_resolution() {
        tauri::async_runtime::block_on(async {
            let (tx, readiness) = StartupReadiness::channel();
            let expected = EngineConnectionInfo {
                url: "http://127.0.0.1:41234".to_string(),
                token: "test-session-token".to_string(),
                desktop_keychain_available: true,
            };

            let waiter_a = tauri::async_runtime::spawn({
                let r = readiness.clone();
                async move { r.wait().await }
            });
            let waiter_b = tauri::async_runtime::spawn({
                let r = readiness.clone();
                async move { r.wait().await }
            });

            let expected_tx = expected.clone();
            tauri::async_runtime::spawn_blocking(move || {
                std::thread::sleep(Duration::from_millis(25));
                tx.resolve(Ok(expected_tx));
            })
            .await
            .expect("resolver task completed");

            assert_eq!(waiter_a.await.expect("waiter_a join"), Ok(expected.clone()));
            assert_eq!(waiter_b.await.expect("waiter_b join"), Ok(expected));
        });
    }

    #[test]
    fn get_engine_connection_readiness_returns_error_on_startup_failure() {
        tauri::async_runtime::block_on(async {
            let (tx, readiness) = StartupReadiness::channel();
            let waiter = tauri::async_runtime::spawn({
                let r = readiness.clone();
                async move { r.wait().await }
            });

            tx.resolve(Err("failed to bind loopback socket".to_string()));

            let err = waiter
                .await
                .expect("waiter join")
                .expect_err("expected startup failure error");
            assert_eq!(err, "failed to bind loopback socket");
        });
    }

    #[test]
    fn get_engine_connection_readiness_never_hangs_when_sender_dropped() {
        tauri::async_runtime::block_on(async {
            let (tx, readiness) = StartupReadiness::channel();
            drop(tx);
            let err = readiness
                .wait()
                .await
                .expect_err("dropped sender must resolve with error");
            assert!(err.contains("startup failed"));
        });
    }

    #[test]
    fn boot_embedded_server_and_shutdown_lifecycle() {
        let dir = std::env::temp_dir().join(format!("solaris_desktop_boot_{}", Uuid::new_v4()));
        let (startup_tx, readiness) = StartupReadiness::channel();
        let workspace_dir = Arc::new(Mutex::new(dir.clone()));
        let lifecycle = Arc::new(Mutex::new(ServerLifecycle::Starting));

        let startup_task = tauri::async_runtime::spawn(boot_embedded_server(
            dir.clone(),
            "desktop-test-token".to_string(),
            Arc::clone(&workspace_dir),
            Arc::clone(&lifecycle),
            startup_tx,
            || None,
        ));

        let state = DesktopServerState {
            workspace_dir,
            lifecycle,
            readiness: readiness.clone(),
            startup_task: Mutex::new(Some(startup_task)),
            selected_export_dir: Mutex::new(None),
        };

        let conn = tauri::async_runtime::block_on(state.readiness.wait())
            .expect("embedded server should boot and resolve connection info");
        assert!(conn.url.starts_with("http://127.0.0.1:"));
        assert_eq!(conn.token, "desktop-test-token");
        assert!(conn.desktop_keychain_available);

        shutdown_desktop_server(&state);
        assert!(matches!(
            *state.lifecycle.lock().unwrap(),
            ServerLifecycle::Exiting
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_openrouter_key_rejects_empty_input() {
        let err = tauri::async_runtime::block_on(save_openrouter_key("   ".to_string()))
            .expect_err("empty key should fail");
        assert_eq!(err, "OpenRouter API key cannot be empty");
    }

    #[test]
    fn save_export_file_preserves_authorization_and_confinement_rules() {
        let root = std::env::temp_dir().join(format!("solaris_export_rules_{}", Uuid::new_v4()));
        let exports_dir = root.join("exports");
        let allowed_dir = root.join("allowed_dest");
        let unauthorized_dir = root.join("other_dest");
        std::fs::create_dir_all(&exports_dir).unwrap();
        std::fs::create_dir_all(&allowed_dir).unwrap();
        std::fs::create_dir_all(&unauthorized_dir).unwrap();

        let export_src = exports_dir.join("render.mp4");
        let outside_src = root.join("secret.txt");
        std::fs::write(&export_src, b"video-bytes").unwrap();
        std::fs::write(&outside_src, b"secret-bytes").unwrap();

        let canon_allowed = std::fs::canonicalize(&allowed_dir).unwrap();

        // Rejects target_dir not matching selected_export_dir
        let err = save_export_file_blocking(
            root.clone(),
            Some(canon_allowed.clone()),
            || Ok(canon_allowed.clone()),
            export_src.to_string_lossy().to_string(),
            Some("clip.mp4".to_string()),
            Some(unauthorized_dir.to_string_lossy().to_string()),
        )
        .expect_err("unauthorized target dir must be rejected");
        assert_eq!(
            err,
            "requested export folder must be chosen via the folder picker"
        );

        // Rejects source outside exports_root
        let err = save_export_file_blocking(
            root.clone(),
            Some(canon_allowed.clone()),
            || Ok(canon_allowed.clone()),
            outside_src.to_string_lossy().to_string(),
            Some("secret.txt".to_string()),
            Some(allowed_dir.to_string_lossy().to_string()),
        )
        .expect_err("source outside exports_root must be rejected");
        assert_eq!(
            err,
            "requested export path is outside the workspace exports directory"
        );

        // Succeeds for authorized target_dir and confined export file
        let saved = save_export_file_blocking(
            root.clone(),
            Some(canon_allowed.clone()),
            || Ok(canon_allowed.clone()),
            export_src.to_string_lossy().to_string(),
            Some("clip.mp4".to_string()),
            Some(allowed_dir.to_string_lossy().to_string()),
        )
        .expect("authorized export save should succeed");
        assert_eq!(std::fs::read(&saved).unwrap(), b"video-bytes");

        let _ = std::fs::remove_dir_all(&root);
    }
}
