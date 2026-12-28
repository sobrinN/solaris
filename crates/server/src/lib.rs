use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::sync::oneshot;

pub mod backend;
#[cfg(test)]
mod concurrent_storage_tests;
#[cfg(test)]
mod project_mutation_tests;
pub mod routes;
pub mod state;

pub use routes::build_router;
pub use state::{AppState, ServerConfig, is_loopback_host, validate_bind_auth};

pub struct EmbeddedServerHandle {
    state: AppState,
    shutdown_tx: Option<oneshot::Sender<()>>,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for EmbeddedServerHandle {
    fn drop(&mut self) {
        if self.shutdown_tx.is_some() {
            self.trigger_shutdown();
        }
    }
}

impl EmbeddedServerHandle {
    pub fn trigger_shutdown(&mut self) {
        self.state.inner.shutdown.cancel();
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }

    pub async fn shutdown_with_timeout(mut self, timeout: Duration) {
        let deadline = tokio::time::Instant::now() + timeout;
        self.trigger_shutdown();
        self.state.cancel_all_active_jobs().await;

        let server_remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if tokio::time::timeout(server_remaining, &mut self.handle)
            .await
            .is_err()
        {
            tracing::warn!(
                "embedded solaris-server did not finish shutdown within {timeout:?}; aborting task"
            );
            self.handle.abort();
        }

        let flush_remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if tokio::time::timeout(flush_remaining, async {
            tokio::join!(
                self.state.flush_all_pending_projects(),
                self.state.flush_all_pending_brands(),
            );
        })
        .await
        .is_err()
        {
            tracing::warn!(
                "embedded solaris-server timed out flushing pending projects and brands within {timeout:?}"
            );
        }

        let bg_remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        self.state.wait_for_background_tasks(bg_remaining).await;
    }
}

pub async fn spawn_embedded_handle(
    config: ServerConfig,
) -> Result<(SocketAddr, EmbeddedServerHandle), std::io::Error> {
    validate_bind_auth(&config.host, config.auth_token.as_deref())?;
    let host = config.host.clone();
    let port = config.port;
    let state = tokio::task::spawn_blocking(move || AppState::initialize(&config))
        .await
        .map_err(|e| std::io::Error::other(format!("server initialization task failed: {e}")))??;
    let shutdown_token = state.inner.shutdown.clone();
    let app = build_router(state.clone());
    let listener = TcpListener::bind((host.as_str(), port)).await?;
    let bound_addr = listener.local_addr()?;
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let token_bg = shutdown_token.clone();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
                token_bg.cancel();
            })
            .await;
    });
    Ok((
        bound_addr,
        EmbeddedServerHandle {
            state,
            shutdown_tx: Some(shutdown_tx),
            handle,
        },
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use solaris_core_ir::{AspectPreset, BrandPlaybook, Project};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use uuid::Uuid;

    use super::*;

    #[tokio::test]
    async fn spawn_embedded_handle_lifecycle() {
        let dir = std::env::temp_dir().join(format!("solaris_embedded_test_{}", Uuid::new_v4()));
        let config = ServerConfig {
            host: "127.0.0.1".to_string(),
            port: 0,
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        };

        let (addr, handle) = spawn_embedded_handle(config)
            .await
            .expect("spawn embedded server");
        assert!(addr.ip().is_loopback());
        assert_ne!(addr.port(), 0);

        let mut stream = TcpStream::connect(addr)
            .await
            .expect("connect to embedded server");
        stream
            .write_all(
                b"GET /api/v1/health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
            )
            .await
            .expect("write health request");
        let mut response = String::new();
        stream
            .read_to_string(&mut response)
            .await
            .expect("read health response");
        assert!(
            response.starts_with("HTTP/1.1 200 OK"),
            "unexpected health response: {response}"
        );
        drop(stream);

        handle.shutdown_with_timeout(Duration::from_secs(3)).await;
        assert!(
            TcpStream::connect(addr).await.is_err(),
            "embedded server should stop accepting connections after shutdown"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn spawn_embedded_handle_does_not_block_async_worker_on_populated_workspace() {
        let dir = std::env::temp_dir().join(format!(
            "solaris_embedded_nonblocking_boot_{}",
            Uuid::new_v4()
        ));
        let projects_dir = dir.join("projects");
        let brands_dir = dir.join("brands");
        std::fs::create_dir_all(&projects_dir).expect("create projects dir");
        std::fs::create_dir_all(&brands_dir).expect("create brands dir");

        for i in 0..200 {
            let mut project =
                Project::new_default(format!("Boot Test Project {i}"), AspectPreset::Vertical9x16);
            project.id = format!("boot-proj-{i:04}");
            let raw = serde_json::to_string_pretty(&project).expect("serialize project");
            std::fs::write(projects_dir.join(format!("{}.json", project.id)), raw)
                .expect("write project json");
        }
        for i in 0..50 {
            let mut brand = BrandPlaybook::solaris_default();
            brand.id = format!("boot-brand-{i:04}");
            brand.name = format!("Boot Test Brand {i}");
            let raw = serde_json::to_string_pretty(&brand).expect("serialize brand");
            std::fs::write(brands_dir.join(format!("{}.json", brand.id)), raw)
                .expect("write brand json");
        }

        let config = ServerConfig {
            host: "127.0.0.1".to_string(),
            port: 0,
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        };

        let ticks = Arc::new(AtomicUsize::new(0));
        let ticks_bg = Arc::clone(&ticks);
        let ticker = tokio::spawn(async move {
            loop {
                ticks_bg.fetch_add(1, Ordering::SeqCst);
                tokio::task::yield_now().await;
            }
        });

        let (addr, handle) = spawn_embedded_handle(config)
            .await
            .expect("spawn embedded server on populated workspace");
        ticker.abort();

        let observed_ticks = ticks.load(Ordering::SeqCst);
        assert!(
            observed_ticks > 0,
            "concurrent async task should tick while spawn_embedded_handle loads populated workspace, got {observed_ticks}"
        );
        assert!(addr.ip().is_loopback());

        handle.shutdown_with_timeout(Duration::from_secs(3)).await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn shutdown_with_timeout_cancels_export_jobs_and_waits_for_background_cleanup() {
        let dir =
            std::env::temp_dir().join(format!("solaris_embedded_shutdown_bg_{}", Uuid::new_v4()));
        let config = ServerConfig {
            host: "127.0.0.1".to_string(),
            port: 0,
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        };

        let (_addr, handle) = spawn_embedded_handle(config)
            .await
            .expect("spawn embedded server");

        let cleaned_up = Arc::new(AtomicBool::new(false));
        let cleaned_up_bg = Arc::clone(&cleaned_up);
        let cancel_tok = handle.state.inner.shutdown.child_token();
        handle
            .state
            .inner
            .export_cancels
            .write()
            .await
            .insert("job-1".to_string(), cancel_tok.clone());

        handle.state.spawn_background_task(async move {
            cancel_tok.cancelled().await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            cleaned_up_bg.store(true, Ordering::SeqCst);
        });

        handle.shutdown_with_timeout(Duration::from_secs(3)).await;
        assert!(
            cleaned_up.load(Ordering::SeqCst),
            "shutdown_with_timeout must wait for tracked background tasks to complete cleanup"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
