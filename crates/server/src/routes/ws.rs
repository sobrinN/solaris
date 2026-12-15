use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::response::IntoResponse;
use serde::Deserialize;
use tokio::sync::broadcast::error::RecvError;

use tokio_util::sync::CancellationToken;

use crate::state::AppState;

const WS_SEND_TIMEOUT: Duration = Duration::from_secs(5);
const WS_CLOSE_TIMEOUT: Duration = Duration::from_secs(1);

async fn send_with_timeout_or_shutdown(
    socket: &mut WebSocket,
    msg: Message,
    shutdown: &CancellationToken,
    timeout: Duration,
) -> bool {
    tokio::select! {
        res = tokio::time::timeout(timeout, socket.send(msg)) => {
            matches!(res, Ok(Ok(())))
        }
        _ = shutdown.cancelled() => false,
    }
}

#[derive(Deserialize)]
pub struct WsQuery {
    pub project_id: Option<String>,
}

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    Query(query): Query<WsQuery>,
    State(state): State<AppState>,
) -> impl IntoResponse {
    ws.protocols(["solaris.v1"])
        .on_upgrade(move |socket| handle_ws(socket, state, query.project_id))
}

async fn handle_ws(mut socket: WebSocket, state: AppState, project_filter: Option<String>) {
    let mut rx = state.inner.events_tx.subscribe();
    let mut heartbeat = tokio::time::interval(Duration::from_secs(30));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    heartbeat.tick().await; // consume immediate initial tick
    let mut awaiting_pong = false;

    loop {
        tokio::select! {
            recv_res = rx.recv() => {
                match recv_res {
                    Ok(event) => {
                        if !event.matches_project(project_filter.as_deref()) {
                            continue;
                        }
                        if !send_with_timeout_or_shutdown(
                            &mut socket,
                            Message::Text(event.json.clone()),
                            &state.inner.shutdown,
                            WS_SEND_TIMEOUT,
                        )
                        .await
                        {
                            break;
                        }
                    }
                    Err(RecvError::Lagged(skipped)) => {
                        tracing::warn!(
                            skipped,
                            project_filter = ?project_filter,
                            "websocket event stream lagged; closing socket for client resync"
                        );
                        let _ = send_with_timeout_or_shutdown(
                            &mut socket,
                            Message::Close(None),
                            &state.inner.shutdown,
                            WS_CLOSE_TIMEOUT,
                        )
                        .await;
                        break;
                    }
                    Err(RecvError::Closed) => break,
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Ping(payload))) => {
                        if !send_with_timeout_or_shutdown(
                            &mut socket,
                            Message::Pong(payload),
                            &state.inner.shutdown,
                            WS_SEND_TIMEOUT,
                        )
                        .await
                        {
                            break;
                        }
                    }
                    Some(Ok(Message::Pong(_))) => {
                        awaiting_pong = false;
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                        break;
                    }
                    Some(Ok(_)) => {}
                }
            }
            _ = heartbeat.tick() => {
                if awaiting_pong {
                    tracing::warn!(
                        project_filter = ?project_filter,
                        "websocket heartbeat pong timed out; closing unresponsive socket"
                    );
                    let _ = send_with_timeout_or_shutdown(
                        &mut socket,
                        Message::Close(None),
                        &state.inner.shutdown,
                        WS_CLOSE_TIMEOUT,
                    )
                    .await;
                    break;
                }
                awaiting_pong = true;
                if !send_with_timeout_or_shutdown(
                    &mut socket,
                    Message::Ping(Vec::new().into()),
                    &state.inner.shutdown,
                    WS_SEND_TIMEOUT,
                )
                .await
                {
                    break;
                }
            }
            _ = state.inner.shutdown.cancelled() => {
                let _ = tokio::time::timeout(WS_CLOSE_TIMEOUT, socket.send(Message::Close(None))).await;
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn handle_ws_does_not_reserialize_envelopes_per_subscriber() {
        let src = include_str!("ws.rs");
        let handler_section = src
            .split("#[cfg(test)]")
            .next()
            .expect("handler section before tests");
        assert!(
            !handler_section.contains("serde_json::to_string"),
            "handle_ws must forward pre-serialized BroadcastEvent frames without calling serde_json::to_string"
        );
    }
}
