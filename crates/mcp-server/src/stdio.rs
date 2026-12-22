use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;

use reqwest::Client;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, RwLock};
use tokio::task::JoinSet;

#[derive(Clone)]
struct BridgeState {
    http: Client,
    endpoint: Arc<String>,
    auth_token: Option<String>,
    session_id: Arc<RwLock<Option<String>>>,
    last_init_payload: Arc<RwLock<Option<String>>>,
    reinit_lock: Arc<Mutex<()>>,
}

/// Forwards stdio JSON-RPC messages directly to `solaris-server`'s `/mcp`
/// Streamable HTTP endpoint concurrently so external CLI agents (Codex, Claude Code,
/// Antigravity) get full feature parity including `preview.capture_frame`,
/// `preview.seek`, `media.extract_keyframes`, and live UI cursor pulses.
pub async fn run_stdio_http_bridge(
    server_url: &str,
    auth_token: Option<&str>,
) -> std::io::Result<()> {
    let endpoint = Arc::new(format!("{}/mcp", server_url.trim_end_matches('/')));
    let auth_token = auth_token.map(str::to_string);
    let http = Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(120))
        .build()
        .unwrap_or_else(|_| Client::new());
    let bridge = BridgeState {
        http,
        endpoint,
        auth_token,
        session_id: Arc::new(RwLock::new(None)),
        last_init_payload: Arc::new(RwLock::new(None)),
        reinit_lock: Arc::new(Mutex::new(())),
    };
    let stdout = Arc::new(Mutex::new(tokio::io::stdout()));
    let mut inflight = JoinSet::new();

    let stdin = tokio::io::stdin();
    let mut lines = BufReader::new(stdin).lines();

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let parsed: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                write_single_json_line(&stdout, &err_resp.to_string()).await?;
                continue;
            }
        };
        let req_id = parsed.get("id").cloned();
        let is_init = parsed
            .get("method")
            .and_then(|v| v.as_str())
            .is_some_and(|m| m == "initialize");

        let fut = forward_one_message(
            bridge.clone(),
            stdout.clone(),
            trimmed.to_string(),
            req_id,
            is_init,
        );

        // Reap finished background tasks continuously so long sessions never accumulate JoinSet handles.
        while inflight.try_join_next().is_some() {}

        // Run `initialize` synchronously so the negotiated `mcp-session-id` is stored before concurrent calls.
        if is_init {
            fut.await?;
        } else {
            inflight.spawn(async move {
                let _ = fut.await;
            });
        }
    }

    while inflight.join_next().await.is_some() {}
    Ok(())
}

async fn send_mcp_http_request(
    bridge: &BridgeState,
    payload: &str,
    session_id: Option<&str>,
) -> Result<reqwest::Response, reqwest::Error> {
    let mut req = bridge
        .http
        .post(bridge.endpoint.as_str())
        .header(CONTENT_TYPE, "application/json")
        .body(payload.to_string());
    if let Some(tok) = &bridge.auth_token {
        req = req.header(AUTHORIZATION, format!("Bearer {tok}"));
    }
    if let Some(sid) = session_id {
        req = req.header("mcp-session-id", sid);
    }
    req.send().await
}

fn extract_mcp_session_id(resp: &reqwest::Response) -> Option<String> {
    resp.headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

async fn reinitialize_session_after_404(
    bridge: &BridgeState,
    expired_sid: Option<&str>,
) -> Option<String> {
    let init_payload = bridge.last_init_payload.read().await.clone()?;
    let _guard = bridge.reinit_lock.lock().await;
    // Another concurrent request may already have re-initialized the session.
    let current_sid = bridge.session_id.read().await.clone();
    if current_sid.is_some() && current_sid.as_deref() != expired_sid {
        return current_sid;
    }
    *bridge.session_id.write().await = None;
    let resp = send_mcp_http_request(bridge, &init_payload, None)
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let new_sid = extract_mcp_session_id(&resp)?;
    *bridge.session_id.write().await = Some(new_sid.clone());
    Some(new_sid)
}

async fn forward_one_message<W: AsyncWrite + Unpin + Send>(
    bridge: BridgeState,
    stdout: Arc<Mutex<W>>,
    payload: String,
    req_id: Option<Value>,
    is_init: bool,
) -> std::io::Result<()> {
    let used_sid = bridge.session_id.read().await.clone();
    let send_res = send_mcp_http_request(&bridge, &payload, used_sid.as_deref()).await;

    let resp = match send_res {
        Ok(resp) => {
            if resp.status() == reqwest::StatusCode::NOT_FOUND && !is_init {
                if let Some(new_sid) =
                    reinitialize_session_after_404(&bridge, used_sid.as_deref()).await
                {
                    match send_mcp_http_request(&bridge, &payload, Some(&new_sid)).await {
                        Ok(retry_resp) => retry_resp,
                        Err(err) => {
                            if let Some(id) = req_id {
                                let err_resp = json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "error": { "code": -32603, "message": format!("Failed to reach solaris-server at {}: {err}", bridge.endpoint) }
                                });
                                write_single_json_line(&stdout, &err_resp.to_string()).await?;
                            }
                            return Ok(());
                        }
                    }
                } else {
                    *bridge.session_id.write().await = None;
                    resp
                }
            } else {
                resp
            }
        }
        Err(err) => {
            if let Some(id) = req_id {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32603, "message": format!("Failed to reach solaris-server at {}: {err}", bridge.endpoint) }
                });
                write_single_json_line(&stdout, &err_resp.to_string()).await?;
            }
            return Ok(());
        }
    };

    if let Some(sid) = extract_mcp_session_id(&resp) {
        *bridge.session_id.write().await = Some(sid);
    }
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        *bridge.session_id.write().await = None;
    }
    if status == reqwest::StatusCode::ACCEPTED {
        return Ok(());
    }
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        if let Some(id) = req_id {
            let err_resp = json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32603, "message": format!("solaris-server HTTP {status}: {body}") }
            });
            write_single_json_line(&stdout, &err_resp.to_string()).await?;
        }
        return Ok(());
    }
    if is_init
        && let Ok(val) = serde_json::from_str::<Value>(&body)
        && val.get("result").is_some()
    {
        *bridge.last_init_payload.write().await = Some(payload);
    }
    if !body.trim().is_empty() {
        write_single_json_line(&stdout, body.trim()).await?;
    }
    Ok(())
}

/// Ensures every emitted MCP stdio message is strictly a single line (no embedded CR/LF).
fn compact_single_line_json(raw: &str) -> Cow<'_, str> {
    if !raw.contains('\n') && !raw.contains('\r') {
        return Cow::Borrowed(raw);
    }
    if let Ok(val) = serde_json::from_str::<Value>(raw)
        && let Ok(compact) = serde_json::to_string(&val)
    {
        return Cow::Owned(compact);
    }
    Cow::Owned(raw.replace(['\r', '\n'], " "))
}

async fn write_single_json_line<W: AsyncWrite + Unpin + Send>(
    stdout: &Mutex<W>,
    line: &str,
) -> std::io::Result<()> {
    let single = compact_single_line_json(line);
    let mut guard = stdout.lock().await;
    guard.write_all(single.as_bytes()).await?;
    guard.write_all(b"\n").await?;
    guard.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compacts_multiline_json_to_single_stdio_line() {
        let pretty = "{\n  \"jsonrpc\": \"2.0\",\n  \"id\": 1,\n  \"result\": {}\n}";
        let line = compact_single_line_json(pretty);
        assert!(matches!(line, Cow::Owned(_)));
        assert!(!line.contains('\n'));
        assert!(!line.contains('\r'));
        let parsed: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(parsed["id"], 1);
    }

    #[test]
    fn compact_single_line_json_borrows_compact_payload_and_owns_multiline() {
        let compact = r#"{"jsonrpc":"2.0","id":42,"result":{"ok":true,"note":"escaped\nnewline"}}"#;
        let borrowed = compact_single_line_json(compact);
        assert!(
            matches!(borrowed, Cow::Borrowed(s) if std::ptr::eq(s.as_ptr(), compact.as_ptr())),
            "single-line payload without CR/LF must take zero-allocation Cow::Borrowed fast path"
        );
        assert_eq!(borrowed.as_ref(), compact);

        let crlf_pretty = "{\r\n  \"jsonrpc\": \"2.0\",\r\n  \"id\": 7,\r\n  \"result\": {}\r\n}";
        let owned_crlf = compact_single_line_json(crlf_pretty);
        assert!(
            matches!(owned_crlf, Cow::Owned(_)),
            "multiline CRLF JSON must take Cow::Owned compaction fallback"
        );
        assert!(!owned_crlf.contains('\n'));
        assert!(!owned_crlf.contains('\r'));
        let parsed: Value = serde_json::from_str(&owned_crlf).unwrap();
        assert_eq!(parsed["id"], 7);

        let non_json_multiline = "raw line 1\r\nraw line 2";
        let owned_non_json = compact_single_line_json(non_json_multiline);
        assert!(matches!(owned_non_json, Cow::Owned(_)));
        assert_eq!(owned_non_json.as_ref(), "raw line 1  raw line 2");
    }

    #[tokio::test]
    async fn stdio_bridge_reinitializes_with_negotiated_protocol_version_after_404() {
        use axum::Router;
        use axum::http::HeaderMap;
        use axum::routing::post;
        use solaris_agent_runtime::test_support::StubBackend;

        let server = Arc::new(crate::protocol::McpServer::new(Arc::new(StubBackend)));
        let sessions = Arc::new(crate::http::McpSessionStore::new());
        let srv_clone = Arc::clone(&server);
        let sess_clone = Arc::clone(&sessions);
        let app = Router::new().route(
            "/mcp",
            post(move |headers: HeaderMap, body: String| {
                let srv = Arc::clone(&srv_clone);
                let sess = Arc::clone(&sess_clone);
                async move { crate::http::mcp_post_handler(&srv, &sess, &headers, body).await }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let bridge = BridgeState {
            http: Client::new(),
            endpoint: Arc::new(format!("http://{addr}/mcp")),
            auth_token: None,
            session_id: Arc::new(RwLock::new(None)),
            last_init_payload: Arc::new(RwLock::new(None)),
            reinit_lock: Arc::new(Mutex::new(())),
        };
        let out_buf: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));

        // 1. Initialize with older protocol version 2024-11-05 (which omits structuredContent)
        let init_payload = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#;
        forward_one_message(
            bridge.clone(),
            Arc::clone(&out_buf),
            init_payload.to_string(),
            Some(json!(1)),
            true,
        )
        .await
        .expect("init succeeds");
        let first_sid = bridge
            .session_id
            .read()
            .await
            .clone()
            .expect("session id set");

        // 2. Expire the session on the server
        assert!(sessions.remove(&first_sid).await);

        // 3. Call tools/call -> receives 404, transparently re-initializes with 2024-11-05, retries
        out_buf.lock().await.clear();
        let call_payload = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"project.list","arguments":{}}}"#;
        forward_one_message(
            bridge.clone(),
            Arc::clone(&out_buf),
            call_payload.to_string(),
            Some(json!(2)),
            false,
        )
        .await
        .expect("call succeeds after 404 re-init");

        let new_sid = bridge
            .session_id
            .read()
            .await
            .clone()
            .expect("new session id set");
        assert_ne!(first_sid, new_sid);

        let output_str = String::from_utf8(out_buf.lock().await.clone()).unwrap();
        let lines: Vec<&str> = output_str.lines().collect();
        assert_eq!(
            lines.len(),
            1,
            "transparent re-init must not emit extra stdout lines"
        );
        let resp: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(resp["id"], 2);
        assert!(
            resp["result"].is_object(),
            "retried tools/call must succeed"
        );
        assert!(
            resp["result"].get("structuredContent").is_none(),
            "re-initialized session must preserve negotiated 2024-11-05 protocol version"
        );

        server_task.abort();
    }

    #[tokio::test]
    #[ignore]
    async fn bench_stdio_multi_mb_writes() {
        use std::time::Instant;

        let payload = format!(
            r#"{{"jsonrpc":"2.0","id":1,"result":{{"content":[{{"type":"image","mimeType":"image/png","data":"{}"}}],"isError":false}}}}"#,
            "A".repeat(2 * 1024 * 1024)
        );
        let sink = Arc::new(Mutex::new(tokio::io::sink()));

        // Warm up
        write_single_json_line(&sink, &payload).await.unwrap();

        let t0 = Instant::now();
        for _ in 0..100 {
            write_single_json_line(&sink, &payload).await.unwrap();
        }
        let write_ms = t0.elapsed().as_secs_f64() * 1000.0;
        println!("BENCH_STDIO: 100x 2MB write_single_json_line={write_ms:.3}ms");
    }
}
