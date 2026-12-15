use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

pub mod backend;
pub mod routes;
pub mod state;

pub use routes::build_router;
pub use state::{AppState, ServerConfig, is_loopback_host, validate_bind_auth};

pub struct EmbeddedServerHandle {
    shutdown_token: CancellationToken,
    shutdown_tx: Option<oneshot::Sender<()>>,
    handle: tokio::task::JoinHandle<()>,
}

impl EmbeddedServerHandle {
    pub fn trigger_shutdown(&mut self) {
        self.shutdown_token.cancel();
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }

    pub async fn shutdown_with_timeout(mut self, timeout: Duration) {
        self.trigger_shutdown();
        if tokio::time::timeout(timeout, &mut self.handle)
            .await
            .is_err()
        {
            tracing::warn!(
                "embedded solaris-server did not finish shutdown within {timeout:?}; aborting task"
            );
            self.handle.abort();
        }
    }
}

pub async fn spawn_embedded_handle(
    config: ServerConfig,
) -> Result<(SocketAddr, EmbeddedServerHandle), std::io::Error> {
    validate_bind_auth(&config.host, config.auth_token.as_deref())?;
    let state = AppState::initialize(&config)?;
    let shutdown_token = state.inner.shutdown.clone();
    let app = build_router(state);
    let listener = TcpListener::bind((config.host.as_str(), config.port)).await?;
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
            shutdown_token,
            shutdown_tx: Some(shutdown_tx),
            handle,
        },
    ))
}

#[cfg(test)]
mod tests {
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
}
