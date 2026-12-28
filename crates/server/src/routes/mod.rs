pub mod agent;
pub mod assets;
pub mod brands;
pub mod exports;
pub mod media;
pub mod projects;
pub mod ws;

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Path as AxumPath, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use solaris_agent_runtime::{GfxLintReport, SolarisBackend, lint_gfx_html};
use solaris_mcp_server::{McpServer, mcp_delete_handler, mcp_post_handler};
use tower_http::cors::{AllowOrigin, CorsLayer};

use solaris_media_engine::ToolchainCapabilities;

use crate::state::{AppState, MAX_GFX_SANDBOX_BYTES, constant_time_eq, validate_safe_id};

const MAX_UPLOAD_BYTES: usize = 2 * 1024 * 1024 * 1024; // 2 GiB
const MAX_GFX_LINT_BODY_BYTES: usize = 1024 * 1024; // 1 MiB

pub fn build_router(state: AppState) -> Router {
    let cors = build_cors_layer(&state);

    let api_protected = Router::new()
        .route(
            "/api/v1/auth/session",
            post(create_session).delete(delete_session),
        )
        .route(
            "/api/v1/projects",
            get(projects::list_projects).post(projects::create_project),
        )
        .route("/api/v1/templates", get(projects::list_templates))
        .route(
            "/api/v1/projects/{id}",
            get(projects::get_project)
                .patch(projects::update_project_metadata)
                .delete(projects::delete_project),
        )
        .route("/api/v1/projects/{id}/ops", post(projects::apply_op))
        .route("/api/v1/projects/{id}/undo", post(projects::undo_project))
        .route("/api/v1/projects/{id}/redo", post(projects::redo_project))
        .route(
            "/api/v1/projects/{id}/locks/{track_id}",
            post(projects::acquire_track_lock).delete(projects::release_track_lock),
        )
        .route(
            "/api/v1/projects/{id}/media/import",
            post(media::import_media).layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES)),
        )
        .route(
            "/api/v1/projects/{id}/media/{media_id}",
            axum::routing::patch(media::update_media_role).delete(media::delete_media),
        )
        .route(
            "/api/v1/projects/{id}/captions/generate",
            post(agent::generate_captions_route),
        )
        .route(
            "/api/v1/gfx/sandbox",
            post(register_gfx_sandbox)
                .layer(DefaultBodyLimit::max(MAX_GFX_SANDBOX_BYTES + 1024 * 1024)),
        )
        .route(
            "/api/v1/gfx/lint",
            post(lint_gfx_html_route).layer(DefaultBodyLimit::max(MAX_GFX_LINT_BODY_BYTES)),
        )
        .route("/api/v1/projects/{id}/export", post(exports::start_export))
        .route("/api/v1/exports/{job_id}", get(exports::get_export_job))
        .route(
            "/api/v1/brands",
            get(brands::list_brands).post(brands::upsert_brand),
        )
        .route("/api/v1/brands/{id}", put(brands::update_brand))
        .route(
            "/api/v1/brands/{id}/media",
            post(brands::upload_brand_media).layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES)),
        )
        .route(
            "/api/v1/brands/{id}/media/{asset_id}",
            patch(brands::update_brand_media).delete(brands::delete_brand_media),
        )
        .route("/api/v1/brands/{id}/lut", get(brands::get_brand_lut))
        .route(
            "/api/v1/assets",
            get(assets::list_assets).post(assets::save_asset),
        )
        .route("/api/v1/assets/export", get(assets::export_asset_pack))
        .route("/api/v1/assets/import", post(assets::import_asset_pack))
        .route(
            "/api/v1/assets/restore-starters",
            post(assets::restore_starter_assets),
        )
        .route("/api/v1/assets/{id}", delete(assets::delete_asset))
        .route("/api/v1/agent/status", get(agent::get_agent_status))
        .route(
            "/api/v1/agent/credentials",
            post(agent::set_agent_credentials).delete(agent::clear_agent_credentials),
        )
        .route("/api/v1/agent/models", get(agent::get_recommended_models))
        .route("/api/v1/agent/skills", get(agent::get_skills))
        .route("/api/v1/agent/plan", post(agent::generate_plan))
        .route(
            "/api/v1/logs",
            get(agent::get_logs).delete(agent::clear_logs),
        )
        .route(
            "/api/v1/projects/{id}/swarm/run",
            post(agent::start_swarm_run),
        )
        .route("/api/v1/projects/{id}/qa", post(agent::run_project_qa))
        .route(
            "/api/v1/projects/{id}/swarm/{run_id}",
            get(agent::get_swarm_run),
        )
        .route(
            "/api/v1/projects/{id}/swarm/{run_id}/cancel",
            post(agent::cancel_swarm_run),
        )
        .route(
            "/api/v1/projects/{id}/media/{media_id}/transcribe",
            post(agent::transcribe_media_route),
        )
        .route("/mcp", post(mcp_http_post).delete(mcp_http_delete))
        .layer(middleware::from_fn_with_state(state.clone(), auth_guard));

    let stream_and_ws = Router::new()
        .route(
            "/api/v1/projects/{id}/media/{media_id}/stream",
            get(media::stream_media),
        )
        .route(
            "/api/v1/brands/{id}/media/{asset_id}/stream",
            get(brands::stream_brand_media),
        )
        .route(
            "/api/v1/exports/{job_id}/download",
            get(exports::download_export),
        )
        .route("/api/v1/ws", get(ws::ws_handler))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            stream_or_ws_auth_guard,
        ));

    let mut router = Router::new()
        .route("/api/v1/health", get(health))
        .route("/api/v1/gfx/sandbox/{sandbox_id}", get(serve_gfx_sandbox))
        .merge(api_protected)
        .merge(stream_and_ws)
        .layer(cors);

    if state.inner.static_dir.is_some() {
        router = router.fallback(serve_static_ui);
    }

    router.with_state(state)
}

async fn serve_static_ui(State(state): State<AppState>, req: Request) -> Response {
    let Some(root) = &state.inner.static_dir else {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(axum::body::Body::empty())
            .unwrap();
    };
    let method = req.method().clone();
    if method != Method::GET && method != Method::HEAD {
        return Response::builder()
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .header(header::ALLOW, "GET, HEAD")
            .body(axum::body::Body::empty())
            .unwrap();
    }
    let req_path = req.uri().path().trim_start_matches('/');
    if req_path == "api"
        || req_path.starts_with("api/")
        || req_path == "mcp"
        || req_path.starts_with("mcp/")
    {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(axum::body::Body::empty())
            .unwrap();
    }

    let candidate = if req_path.is_empty() {
        root.join("index.html")
    } else {
        root.join(req_path)
    };
    let target = match tokio::fs::canonicalize(&candidate).await {
        Ok(canon) if canon.starts_with(root) && canon.is_file() => canon,
        _ => root.join("index.html"),
    };

    match tokio::fs::read(&target).await {
        Ok(bytes) => {
            let mime = static_mime(&target);
            let len = bytes.len();
            let body = if method == Method::HEAD {
                axum::body::Body::empty()
            } else {
                axum::body::Body::from(bytes)
            };
            let mut resp = Response::new(body);
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
            resp.headers_mut().insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            if mime.starts_with("text/html") {
                resp.headers_mut().insert(
                    header::CONTENT_SECURITY_POLICY,
                    HeaderValue::from_static("frame-src 'self'; frame-ancestors 'self'"),
                );
            }
            let assets_dir = root.join("assets");
            if target.starts_with(&assets_dir) {
                resp.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("public, max-age=31536000, immutable"),
                );
            } else if target.file_name().and_then(|n| n.to_str()) == Some("index.html") {
                resp.headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            }
            if let Ok(len_val) = HeaderValue::from_str(&len.to_string()) {
                resp.headers_mut().insert(header::CONTENT_LENGTH, len_val);
            }
            resp
        }
        Err(_) => Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(axum::body::Body::empty())
            .unwrap(),
    }
}

fn static_mime(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "wasm" => "application/wasm",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

const DEV_CORS_ORIGINS: &[&str] = &[
    "http://localhost:5173",
    "http://127.0.0.1:5173",
    "http://localhost:4173",
    "http://127.0.0.1:4173",
    "tauri://localhost",
    "http://tauri.localhost",
    "https://tauri.localhost",
];

fn effective_allowed_origins(state: &AppState) -> Vec<String> {
    let mut configured = state.inner.cors_origins.clone();
    if configured.is_empty()
        && let Ok(extra) = std::env::var("SOLARIS_CORS_ORIGINS")
    {
        configured = extra
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
    }

    let mut origins = Vec::new();
    if state.inner.is_loopback {
        for o in DEV_CORS_ORIGINS {
            origins.push((*o).to_string());
        }
    }
    for o in configured {
        if !origins.iter().any(|existing| existing == &o) {
            origins.push(o);
        }
    }
    origins
}

fn build_cors_layer(state: &AppState) -> CorsLayer {
    let origins: Vec<HeaderValue> = effective_allowed_origins(state)
        .into_iter()
        .filter_map(|o| HeaderValue::from_str(&o).ok())
        .collect();

    CorsLayer::new()
        .allow_origin(AllowOrigin::list(origins))
        .allow_credentials(true)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            header::RANGE,
            header::ACCEPT,
            header::IF_NONE_MATCH,
            HeaderName::from_static("sec-websocket-protocol"),
            HeaderName::from_static("mcp-session-id"),
        ])
        .expose_headers([
            HeaderName::from_static("mcp-session-id"),
            header::CONTENT_DISPOSITION,
            header::ETAG,
        ])
}

fn is_origin_allowed(state: &AppState, headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let origin = origin.trim();
    if effective_allowed_origins(state)
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(origin))
    {
        return true;
    }
    // Allow exact same-origin requests matching the Host header
    if let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) {
        let host = host.trim();
        let expected_http = format!("http://{host}");
        let expected_https = format!("https://{host}");
        if origin.eq_ignore_ascii_case(&expected_http)
            || origin.eq_ignore_ascii_case(&expected_https)
        {
            return true;
        }
    }
    false
}

fn is_host_allowed(state: &AppState, headers: &HeaderMap) -> bool {
    if !state.inner.is_loopback {
        return true;
    }
    let Some(host_hdr) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let host = host_hdr.trim();
    let bare = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host.split(':').next().unwrap_or("")
    };
    crate::state::is_loopback_host(bare)
}

fn extract_session_cookie(headers: &HeaderMap) -> Option<&str> {
    let cookie_hdr = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in cookie_hdr.split(';') {
        if let Some(val) = part.trim().strip_prefix("solaris_session=") {
            return Some(val);
        }
    }
    None
}

async fn has_valid_bearer_or_session(
    state: &AppState,
    headers: &HeaderMap,
    expected: &str,
) -> bool {
    if let Some(auth_val) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        && constant_time_eq(auth_val.as_bytes(), expected.as_bytes())
    {
        return true;
    }

    if let Some(sid) = extract_session_cookie(headers)
        && state.verify_session_id(sid).await
    {
        return true;
    }

    false
}

async fn auth_guard(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    if !is_host_allowed(&state, req.headers()) {
        return Err(StatusCode::FORBIDDEN);
    }
    if matches!(
        *req.method(),
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    ) && req.headers().contains_key(header::ORIGIN)
        && !is_origin_allowed(&state, req.headers())
    {
        return Err(StatusCode::FORBIDDEN);
    }
    if let Some(expected) = &state.inner.auth_token
        && !has_valid_bearer_or_session(&state, req.headers(), expected).await
    {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(next.run(req).await)
}

async fn stream_or_ws_auth_guard(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    if !is_host_allowed(&state, req.headers()) {
        return Err(StatusCode::FORBIDDEN);
    }
    if req.uri().path() == "/api/v1/ws" && !is_origin_allowed(&state, req.headers()) {
        return Err(StatusCode::FORBIDDEN);
    }

    let Some(expected) = &state.inner.auth_token else {
        return Ok(next.run(req).await);
    };

    if has_valid_bearer_or_session(&state, req.headers(), expected).await {
        return Ok(next.run(req).await);
    }

    // Check ephemeral read-only media ticket in query string (?ticket=...)
    if let Some(query) = req.uri().query() {
        for pair in query.split('&') {
            if let Some(ticket) = pair.strip_prefix("ticket=")
                && state.verify_media_ticket(ticket).await
            {
                return Ok(next.run(req).await);
            }
        }
    }

    // Check WebSocket subprotocol ticket (Sec-WebSocket-Protocol: solaris.v1, solaris.ticket.<t>)
    if let Some(proto_hdr) = req
        .headers()
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|v| v.to_str().ok())
    {
        for proto in proto_hdr.split(',').map(str::trim) {
            if let Some(ticket) = proto.strip_prefix("solaris.ticket.")
                && state.verify_media_ticket(ticket).await
            {
                return Ok(next.run(req).await);
            }
        }
    }

    Err(StatusCode::UNAUTHORIZED)
}

#[derive(Serialize)]
struct SessionResponse {
    media_ticket: String,
    expires_in_sec: u64,
}

fn should_set_secure_cookie(state: &AppState, headers: &HeaderMap) -> bool {
    if !state.inner.is_loopback {
        return true;
    }
    if headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .next()
                .is_some_and(|p| p.trim().eq_ignore_ascii_case("https"))
        })
    {
        return true;
    }
    headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|o| o.trim().to_ascii_lowercase().starts_with("https://"))
}

async fn create_session(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, (StatusCode, String)> {
    let session_id = if state.inner.auth_token.is_some() {
        Some(state.issue_session_id().await)
    } else {
        None
    };
    let ticket = state.issue_media_ticket(session_id.clone()).await;
    let body = serde_json::to_string(&SessionResponse {
        media_ticket: ticket,
        expires_in_sec: 1800,
    })
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let mut resp = Response::new(axum::body::Body::from(body));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    if let Some(sid) = session_id {
        let secure_flag = if should_set_secure_cookie(&state, &headers) {
            "; Secure"
        } else {
            ""
        };
        if let Ok(cookie) = HeaderValue::from_str(&format!(
            "solaris_session={sid}; HttpOnly; SameSite=Lax; Path=/api/v1; Max-Age=1800{secure_flag}"
        )) {
            resp.headers_mut().insert(header::SET_COOKIE, cookie);
        }
    }
    Ok(resp)
}

async fn delete_session(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(sid) = extract_session_cookie(&headers) {
        state.revoke_session_id(sid).await;
    }
    let secure_flag = if should_set_secure_cookie(&state, &headers) {
        "; Secure"
    } else {
        ""
    };
    let mut resp = Response::new(axum::body::Body::empty());
    *resp.status_mut() = StatusCode::NO_CONTENT;
    if let Ok(cookie) = HeaderValue::from_str(&format!(
        "solaris_session=; HttpOnly; SameSite=Lax; Path=/api/v1; Max-Age=0{secure_flag}"
    )) {
        resp.headers_mut().insert(header::SET_COOKIE, cookie);
    }
    resp
}

#[derive(Deserialize)]
struct GfxLintRequest {
    html: String,
}

async fn lint_gfx_html_route(
    Json(req): Json<GfxLintRequest>,
) -> Result<Json<GfxLintReport>, (StatusCode, String)> {
    if req.html.len() > MAX_GFX_SANDBOX_BYTES {
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("GFX lint HTML exceeds maximum size of {MAX_GFX_SANDBOX_BYTES} bytes"),
        ));
    }
    Ok(Json(lint_gfx_html(&req.html)))
}

#[derive(Deserialize)]
struct GfxSandboxRequest {
    html: String,
}

#[derive(Serialize)]
struct GfxSandboxResponse {
    id: String,
    path: String,
    token: String,
    expires_in_sec: u64,
}

async fn register_gfx_sandbox(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<GfxSandboxRequest>,
) -> Result<Json<GfxSandboxResponse>, (StatusCode, String)> {
    let id = state.register_gfx_sandbox(req.html).await?;
    let session_id = extract_session_cookie(&headers).map(str::to_string);
    let (token, expires_in_sec) = state.issue_gfx_sandbox_token(&id, session_id).await;
    Ok(Json(GfxSandboxResponse {
        path: format!("/api/v1/gfx/sandbox/{id}"),
        id,
        token,
        expires_in_sec,
    }))
}

async fn serve_gfx_sandbox(
    State(state): State<AppState>,
    AxumPath(sandbox_id): AxumPath<String>,
    headers: HeaderMap,
    uri: axum::http::Uri,
) -> Result<Response, (StatusCode, String)> {
    if !is_host_allowed(&state, &headers) {
        return Err((StatusCode::FORBIDDEN, "Forbidden host".to_string()));
    }
    if let Some(expected) = &state.inner.auth_token {
        let mut authorized = has_valid_bearer_or_session(&state, &headers, expected).await;
        if !authorized && let Some(query) = uri.query() {
            for pair in query.split('&') {
                if let Some(tok) = pair.strip_prefix("token=")
                    && state.verify_gfx_sandbox_token(&sandbox_id, tok).await
                {
                    authorized = true;
                    break;
                }
            }
        }
        if !authorized {
            return Err((StatusCode::UNAUTHORIZED, "Unauthorized".to_string()));
        }
    }
    validate_safe_id(&sandbox_id)?;
    let Some(html) = state.get_gfx_sandbox(&sandbox_id).await else {
        return Err((
            StatusCode::NOT_FOUND,
            format!("GFX sandbox '{sandbox_id}' not found"),
        ));
    };
    let mut resp = Response::new(axum::body::Body::from(html));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    resp.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=300"),
    );
    resp.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src data:; font-src 'self' http://127.0.0.1:* data: blob:; sandbox allow-scripts",
        ),
    );
    Ok(resp)
}

async fn mcp_http_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if !is_origin_allowed(&state, &headers) || !is_host_allowed(&state, &headers) {
        return Response::builder()
            .status(StatusCode::FORBIDDEN)
            .body(axum::body::Body::from(
                "MCP request rejected: disallowed Origin or Host header",
            ))
            .unwrap();
    }
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| {
            ct.split(';')
                .next()
                .is_some_and(|mt| mt.trim().eq_ignore_ascii_case("application/json"))
        });
    if !is_json {
        return Response::builder()
            .status(StatusCode::UNSUPPORTED_MEDIA_TYPE)
            .body(axum::body::Body::from(
                "MCP requests require Content-Type: application/json",
            ))
            .unwrap();
    }
    let sessions = state.inner.mcp_sessions.clone();
    let backend: Arc<dyn SolarisBackend> = Arc::new(state);
    let server = McpServer::new(backend);
    mcp_post_handler(&server, &sessions, &headers, body).await
}

async fn mcp_http_delete(State(state): State<AppState>, headers: HeaderMap) -> StatusCode {
    if !is_origin_allowed(&state, &headers) || !is_host_allowed(&state, &headers) {
        return StatusCode::FORBIDDEN;
    }
    mcp_delete_handler(&state.inner.mcp_sessions, &headers).await
}

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    version: &'static str,
    storage_backend: &'static str,
    toolchain: ToolchainCapabilities,
}

async fn health(State(state): State<AppState>) -> Json<HealthResponse> {
    let mut toolchain = state.inner.capabilities.clone();
    toolchain.whisper_model_ready = state.discover_whisper_model_cached(false).await.is_some();
    Json(HealthResponse {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
        storage_backend: state.inner.storage.backend_kind(),
        toolchain,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request as HttpRequest;
    use chrono::Utc;
    use std::path::PathBuf;
    use tower::ServiceExt;

    use crate::state::ServerConfig;
    use solaris_core_ir::{
        AudioSettings, BrandPlaybook, BrandReferenceKind, Clip, ClipKind, Project, TimelineCommand,
        Transform2D,
    };

    fn test_app(name: &str, auth_token: Option<&str>) -> (Router, PathBuf) {
        let dir = std::env::temp_dir().join(format!("solaris_srv_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            auth_token: auth_token.map(str::to_string),
            ..ServerConfig::default()
        })
        .expect("init state");
        (build_router(state), dir)
    }

    #[tokio::test]
    async fn health_and_project_op_undo_flow() {
        let (app, dir) = test_app("flow", None);

        let res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        let create_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/projects")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"name":"demo_short","aspect_preset":"vertical9x16"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_res.status(), StatusCode::CREATED);
        let bytes = axum::body::to_bytes(create_res.into_body(), usize::MAX)
            .await
            .unwrap();
        let created: Project = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(created.tracks.len(), 8);
        assert_eq!(created.tracks[0].id, "t2");
        assert_eq!(created.tracks[1].id, "t1");

        let op_body = serde_json::to_string(&serde_json::json!({
            "command": TimelineCommand::PlaceClip {
                track_id: "v1".to_string(),
                clip: Clip {
                    id: "c1".to_string(),
                    label: "Hook Clip".to_string(),
                    start_sec: 0.0,
                    duration_sec: 3.5,
                    source_in_sec: 0.0,
                    transform: Transform2D::default(),
                    audio: AudioSettings::default(),
                    payload: ClipKind::Media {
                        media_id: "m1".to_string(),
                        ken_burns: false,
                    },
                    transition_in: None,
                    playback_rate: None,
                    speed_ramp: None,
                }
            },
            "meta": {
                "agent_id": "razor-01",
                "role": "razor"
            }
        }))
        .unwrap();

        let op_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/ops", created.id))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(op_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(op_res.status(), StatusCode::OK);

        let undo_res = app
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/undo", created.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(undo_res.status(), StatusCode::OK);
        let undo_bytes = axum::body::to_bytes(undo_res.into_body(), usize::MAX)
            .await
            .unwrap();
        let after_undo: Project = serde_json::from_slice(&undo_bytes).unwrap();
        let v1 = after_undo.tracks.iter().find(|t| t.id == "v1").unwrap();
        assert!(v1.clips.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn brand_reference_media_delete_cleans_lut_and_export_job_routes() {
        let (app, dir) = test_app("brand_export", None);

        let cube_path = dir.join("solar.cube");
        std::fs::write(
            &cube_path,
            "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n",
        )
        .unwrap();

        let body = serde_json::json!({
            "paths": [{ "path": cube_path.to_string_lossy() }],
            "notes": "Signature warm solar LUT"
        })
        .to_string();

        let brand_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/brands/solaris-default/media")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(brand_res.status(), StatusCode::OK);
        let brand_bytes = axum::body::to_bytes(brand_res.into_body(), usize::MAX)
            .await
            .unwrap();
        let updated_brand: BrandPlaybook = serde_json::from_slice(&brand_bytes).unwrap();
        assert_eq!(updated_brand.reference_media.len(), 1);
        assert_eq!(
            updated_brand.reference_media[0].kind,
            BrandReferenceKind::LutCube
        );
        let asset_id = updated_brand.reference_media[0].id.clone();

        // Range streaming check on brand media
        let range_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri(format!(
                        "/api/v1/brands/solaris-default/media/{asset_id}/stream"
                    ))
                    .header(header::RANGE, "bytes=0-10")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(range_res.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            range_res.headers().get(header::CONTENT_LENGTH).unwrap(),
            "11"
        );

        let bad_range = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri(format!(
                        "/api/v1/brands/solaris-default/media/{asset_id}/stream"
                    ))
                    .header(header::RANGE, "bytes=999999-1000000")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_range.status(), StatusCode::RANGE_NOT_SATISFIABLE);

        let lut_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/brands/solaris-default/lut")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(lut_res.status(), StatusCode::OK);

        // Delete LUT reference and ensure default_lut is cleared
        let del_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("DELETE")
                    .uri(format!("/api/v1/brands/solaris-default/media/{asset_id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_res.status(), StatusCode::OK);
        let del_bytes = axum::body::to_bytes(del_res.into_body(), usize::MAX)
            .await
            .unwrap();
        let after_del: BrandPlaybook = serde_json::from_slice(&del_bytes).unwrap();
        assert!(after_del.default_lut.is_none());

        let create_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/projects")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"name":"export_demo","aspect_preset":"vertical9x16"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let proj_bytes = axum::body::to_bytes(create_res.into_body(), usize::MAX)
            .await
            .unwrap();
        let created: Project = serde_json::from_slice(&proj_bytes).unwrap();

        let export_res = app
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/export", created.id))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"format":"mp4","quality":"standard","target_lufs":-14.0}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(export_res.status(), StatusCode::ACCEPTED);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn enforces_bearer_auth_session_tickets_and_blocks_id_traversal() {
        let (app, dir) = test_app("auth_sec", Some("secret-token-123"));

        // Unauthenticated API call fails
        let unauth = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/projects")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // Exchange bearer for session cookie + media ticket
        let sess = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/auth/session")
                    .header(header::AUTHORIZATION, "Bearer secret-token-123")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(sess.status(), StatusCode::OK);
        let set_cookie = sess
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(set_cookie.contains("solaris_session="));
        assert!(set_cookie.contains("Max-Age=1800"));
        assert!(!set_cookie.contains("secret-token-123"));
        let cookie_pair = set_cookie.split(';').next().unwrap().to_string();

        // Opaque session cookie authenticates API requests
        let cookie_auth = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/projects")
                    .header(header::COOKIE, &cookie_pair)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(cookie_auth.status(), StatusCode::OK);

        // MCP rejects missing application/json content-type and disallowed Origin
        let mcp_bad_ct = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header(header::AUTHORIZATION, "Bearer secret-token-123")
                    .header(header::CONTENT_TYPE, "text/plain")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(mcp_bad_ct.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);

        let mcp_bad_origin = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header(header::AUTHORIZATION, "Bearer secret-token-123")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::ORIGIN, "https://evil.example")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(mcp_bad_origin.status(), StatusCode::FORBIDDEN);

        // WebSocket rejects disallowed Origin
        let ws_bad_origin = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/ws")
                    .header(header::AUTHORIZATION, "Bearer secret-token-123")
                    .header(header::ORIGIN, "https://evil.example")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ws_bad_origin.status(), StatusCode::FORBIDDEN);

        // Path traversal in brand ID is rejected
        let bad_brand = app
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/brands")
                    .header(header::AUTHORIZATION, "Bearer secret-token-123")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "id": "../../evil",
                            "name": "Evil",
                            "brand_md": "",
                            "tokens": {
                                "bg": "#080404",
                                "surface": "#1A0E0E",
                                "ink": "#F7F5EF",
                                "accent": "#F05A00",
                                "accent_secondary": "#F7B733",
                                "font_display": "Sora",
                                "font_body": "Sora"
                            },
                            "pacing_rules": "",
                            "updated_at": Utc::now()
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_brand.status(), StatusCode::BAD_REQUEST);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn persists_prompt_and_enforces_track_lock_routes() {
        let (app, dir) = test_app("locks_prompt", None);

        let create_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/projects")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"name":"p1","aspect_preset":"vertical9x16","prompt":"Edit a 20s hook reel"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_res.status(), StatusCode::CREATED);
        let bytes = axum::body::to_bytes(create_res.into_body(), usize::MAX)
            .await
            .unwrap();
        let created: Project = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(created.prompt, "Edit a 20s hook reel");

        let lock_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/locks/t1", created.id))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"agent_id":"caps-01","role":"caps"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(lock_res.status(), StatusCode::NO_CONTENT);

        let conflict_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/locks/t1", created.id))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"agent_id":"razor-01","role":"razor"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(conflict_res.status(), StatusCode::CONFLICT);

        let release_res = app
            .oneshot(
                HttpRequest::builder()
                    .method("DELETE")
                    .uri(format!(
                        "/api/v1/projects/{}/locks/t1?agent_id=caps-01",
                        created.id
                    ))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(release_res.status(), StatusCode::NO_CONTENT);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn agent_status_skills_mcp_http_and_local_swarm_run() {
        let (app, dir) = test_app("phase3_agent_mcp", None);

        let status_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/agent/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(status_res.status(), StatusCode::OK);
        let status_bytes = axum::body::to_bytes(status_res.into_body(), usize::MAX)
            .await
            .unwrap();
        let status_json: serde_json::Value = serde_json::from_slice(&status_bytes).unwrap();
        assert_eq!(status_json["skills_count"], 6);
        assert_eq!(status_json["mcp_http_path"], "/mcp");

        // MCP Streamable HTTP initialize + tools/list + project.create + session invalidation
        let mcp_init = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(mcp_init.status(), StatusCode::OK);
        let mcp_sid = mcp_init
            .headers()
            .get("mcp-session-id")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();

        let mcp_create = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header("mcp-session-id", &mcp_sid)
                    .body(Body::from(
                        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"project.create","arguments":{"name":"mcp_proj"}}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(mcp_create.status(), StatusCode::OK);
        let mcp_bytes = axum::body::to_bytes(mcp_create.into_body(), usize::MAX)
            .await
            .unwrap();
        let mcp_val: serde_json::Value = serde_json::from_slice(&mcp_bytes).unwrap();
        let pid = mcp_val["result"]["structuredContent"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        // DELETE /mcp invalidates the tracked session
        let mcp_del = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("DELETE")
                    .uri("/mcp")
                    .header("mcp-session-id", &mcp_sid)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(mcp_del.status(), StatusCode::NO_CONTENT);

        let mcp_after_del = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header("mcp-session-id", &mcp_sid)
                    .body(Body::from(r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(mcp_after_del.status(), StatusCode::NOT_FOUND);

        // Runtime BYOK OpenRouter credentials update + clear (raw key never echoed)
        let cred_set = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/agent/credentials")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"api_key":"sk-or-v1-test-secret-key","default_model":"google/gemini-2.5-flash"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(cred_set.status(), StatusCode::OK);
        let cred_body = axum::body::to_bytes(cred_set.into_body(), usize::MAX)
            .await
            .unwrap();
        let cred_text = String::from_utf8_lossy(&cred_body);
        assert!(!cred_text.contains("sk-or-v1-test-secret-key"));
        let cred_json: serde_json::Value = serde_json::from_slice(&cred_body).unwrap();
        assert_eq!(cred_json["openrouter_configured"], true);
        assert_eq!(cred_json["default_model"], "google/gemini-2.5-flash");

        let cred_del = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("DELETE")
                    .uri("/api/v1/agent/credentials")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(cred_del.status(), StatusCode::OK);
        let cred_del_json: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(cred_del.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(cred_del_json["openrouter_configured"], false);

        // Trigger local fallback swarm run
        let swarm_res = app
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{pid}/swarm/run"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"prompt":"Assemble a 9:16 edit","allow_local_fallback":true}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(swarm_res.status(), StatusCode::ACCEPTED);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn templates_asset_pack_import_export_and_qa_routes() {
        let (app, dir) = test_app("phase4_tpl_pack_qa", None);

        // 1. Templates list
        let tpl_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/templates")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(tpl_res.status(), StatusCode::OK);
        let tpl_bytes = axum::body::to_bytes(tpl_res.into_body(), usize::MAX)
            .await
            .unwrap();
        let tpl_list: Vec<serde_json::Value> = serde_json::from_slice(&tpl_bytes).unwrap();
        assert_eq!(tpl_list.len(), 2);

        // 2. Create project from template
        let create_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/projects")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"name":"from_tpl","template_id":"talking-head-short"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_res.status(), StatusCode::CREATED);
        let proj_bytes = axum::body::to_bytes(create_res.into_body(), usize::MAX)
            .await
            .unwrap();
        let proj: Project = serde_json::from_slice(&proj_bytes).unwrap();
        assert!(
            !proj
                .tracks
                .iter()
                .find(|t| t.id == "g1")
                .unwrap()
                .clips
                .is_empty()
        );

        // 3. Export asset pack
        let exp_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/assets/export")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(exp_res.status(), StatusCode::OK);
        let exp_bytes = axum::body::to_bytes(exp_res.into_body(), usize::MAX)
            .await
            .unwrap();
        let pack_json: serde_json::Value = serde_json::from_slice(&exp_bytes).unwrap();
        assert_eq!(pack_json["schema_version"], "solaris.asset-pack/v1");
        assert_eq!(
            pack_json["assets"].as_array().unwrap().len(),
            solaris_core_ir::starter_code_assets().len()
        );

        // 4. Reject unsafe <script src=...> on import
        let bad_pack = serde_json::json!({
            "schema_version": "solaris.asset-pack/v1",
            "pack_id": "bad-pack",
            "name": "Bad Pack",
            "assets": [{
                "id": "evil-card",
                "name": "Evil",
                "category": "cards",
                "tags": [],
                "props_schema": {},
                "default_props": {},
                "html_source": "<script src=\"https://evil.test/x.js\"></script>",
                "default_duration_sec": 2.0,
                "created_at": Utc::now()
            }]
        })
        .to_string();
        let bad_imp = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/assets/import")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(bad_pack))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_imp.status(), StatusCode::BAD_REQUEST);

        // 5. Run QA endpoint on templated project
        let qa_res = app
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/qa", proj.id))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"auto_fix":true}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(qa_res.status(), StatusCode::OK);
        let qa_bytes = axum::body::to_bytes(qa_res.into_body(), usize::MAX)
            .await
            .unwrap();
        let qa_json: serde_json::Value = serde_json::from_slice(&qa_bytes).unwrap();
        // A bare template scaffold has only partial G1 beats and no V1/V2 footage yet,
        // so QA should return a structured report with checks and a non-contradictory score.
        assert!(qa_json["score"].as_u64().is_some());
        assert!(
            qa_json["checks"]
                .as_array()
                .is_some_and(|checks| !checks.is_empty())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn delete_and_restore_gfx_assets_persist_across_restart() {
        let (app, dir) = test_app("gfx_delete_restore", None);
        let send = |app: Router, method: &str, uri: &str| {
            let req = HttpRequest::builder()
                .method(method)
                .uri(uri.to_string())
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::empty())
                .unwrap();
            async move { app.oneshot(req).await.unwrap() }
        };

        let res = send(app.clone(), "DELETE", "/api/v1/assets/stat-card-solar").await;
        assert_eq!(res.status(), StatusCode::OK);
        let res = send(app.clone(), "DELETE", "/api/v1/assets/stat-card-solar").await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        let res = send(app.clone(), "DELETE", "/api/v1/assets/..%2Fevil").await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert!(!dir.join("assets/stat-card-solar.json").exists());

        // Restarting on the same workspace must not resurrect a deleted starter.
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("re-init state");
        assert!(
            !state
                .inner
                .assets
                .read()
                .await
                .contains_key("stat-card-solar")
        );
        let app2 = build_router(state.clone());

        let res = send(app2.clone(), "POST", "/api/v1/assets/restore-starters").await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["restored_count"], 1);
        assert!(
            state
                .inner
                .assets
                .read()
                .await
                .contains_key("stat-card-solar")
        );
        assert!(state.inner.dismissed_starters.read().await.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn import_asset_pack_batches_dismissed_writes_cleans_tmp_and_persists_across_restart() {
        let dir = std::env::temp_dir().join(format!(
            "solaris_import_pack_batch_{}",
            uuid::Uuid::new_v4()
        ));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");
        let app = build_router(state.clone());

        let count_tmp_files = |assets_dir: &std::path::Path| -> usize {
            std::fs::read_dir(assets_dir)
                .expect("read assets dir")
                .flatten()
                .filter(|e| e.file_name().to_str().is_some_and(|n| n.ends_with(".tmp")))
                .count()
        };

        // Dismiss all 30 built-in starters.
        let starters = solaris_core_ir::starter_code_assets();
        assert_eq!(starters.len(), 30);
        for starter in &starters {
            state
                .delete_asset(&starter.id)
                .await
                .expect("delete starter");
        }
        assert_eq!(state.inner.dismissed_starters.read().await.len(), 30);

        // Build a 50-asset pack: 30 dismissed starters + 20 custom assets.
        let mut pack_assets = starters.clone();
        for i in 0..20 {
            pack_assets.push(solaris_core_ir::SavedCodeAsset {
                id: format!("pack-custom-{i:02}"),
                name: format!("Pack Custom {i:02}"),
                category: "cards".to_string(),
                tags: vec!["pack".to_string()],
                props_schema: serde_json::json!({}),
                default_props: serde_json::json!({}),
                html_source:
                    "<!doctype html><html><body><div>Custom Pack Asset</div></body></html>"
                        .to_string(),
                default_duration_sec: 3.0,
                created_at: Utc::now(),
            });
        }
        assert_eq!(pack_assets.len(), 50);
        let manifest = solaris_core_ir::build_asset_pack_manifest(
            "batch-50-pack",
            "Batch 50 Pack",
            pack_assets,
        );

        let mut events_rx = state.inner.events_tx.subscribe();
        let writes_before = state.dismissed_starters_writes();
        let res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/assets/import")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(serde_json::to_string(&manifest).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["imported_count"], 50);
        assert_eq!(json["assets"].as_array().unwrap().len(), 50);

        // .dismissed_starters.json must be written at most once (exactly once here).
        assert_eq!(state.dismissed_starters_writes() - writes_before, 1);
        assert!(state.inner.dismissed_starters.read().await.is_empty());

        // Zero .tmp files left behind; all 50 JSON files exist on disk.
        let assets_dir = dir.join("assets");
        assert_eq!(count_tmp_files(&assets_dir), 0);
        for starter in &starters {
            assert!(assets_dir.join(format!("{}.json", starter.id)).exists());
        }
        for i in 0..20 {
            assert!(assets_dir.join(format!("pack-custom-{i:02}.json")).exists());
        }

        // AssetsChanged("imported", None) event emitted.
        let ev = events_rx.recv().await.expect("imported event");
        let decoded = ev.decode_envelope().expect("decode event");
        assert!(matches!(
            decoded.payload,
            solaris_core_ir::EngineEvent::AssetsChanged { ref action, asset_id: None }
            if action == "imported"
        ));

        // Importing a pack with no dismissed starters must perform 0 writes to .dismissed_starters.json.
        let writes_before_custom = state.dismissed_starters_writes();
        let custom_only = solaris_core_ir::build_asset_pack_manifest(
            "custom-only-pack",
            "Custom Only Pack",
            vec![solaris_core_ir::SavedCodeAsset {
                id: "custom-only-1".to_string(),
                name: "Custom Only 1".to_string(),
                category: "cards".to_string(),
                tags: vec![],
                props_schema: serde_json::json!({}),
                default_props: serde_json::json!({}),
                html_source: "<!doctype html><html><body><div>Only</div></body></html>".to_string(),
                default_duration_sec: 2.0,
                created_at: Utc::now(),
            }],
        );
        let res_custom = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/assets/import")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(serde_json::to_string(&custom_only).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_custom.status(), StatusCode::OK);
        assert_eq!(state.dismissed_starters_writes(), writes_before_custom);
        assert_eq!(count_tmp_files(&assets_dir), 0);

        // Injected commit failure (target path is a directory) cleans up all remaining .tmp files.
        std::fs::create_dir_all(assets_dir.join("dir-collision.json"))
            .expect("create colliding dir");
        let failing_pack = solaris_core_ir::build_asset_pack_manifest(
            "failing-commit-pack",
            "Failing Commit Pack",
            vec![
                solaris_core_ir::SavedCodeAsset {
                    id: "dir-collision".to_string(),
                    name: "Dir Collision".to_string(),
                    category: "cards".to_string(),
                    tags: vec![],
                    props_schema: serde_json::json!({}),
                    default_props: serde_json::json!({}),
                    html_source: "<!doctype html><html><body><div>Fail</div></body></html>"
                        .to_string(),
                    default_duration_sec: 2.0,
                    created_at: Utc::now(),
                },
                solaris_core_ir::SavedCodeAsset {
                    id: "after-collision".to_string(),
                    name: "After Collision".to_string(),
                    category: "cards".to_string(),
                    tags: vec![],
                    props_schema: serde_json::json!({}),
                    default_props: serde_json::json!({}),
                    html_source: "<!doctype html><html><body><div>After</div></body></html>"
                        .to_string(),
                    default_duration_sec: 2.0,
                    created_at: Utc::now(),
                },
            ],
        );
        let fail_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/assets/import")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(serde_json::to_string(&failing_pack).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(fail_res.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            count_tmp_files(&assets_dir),
            0,
            "all staged .tmp files must be removed on commit failure"
        );
        let _ = std::fs::remove_dir_all(assets_dir.join("dir-collision.json"));

        // Restart persistence: all 51 persisted assets load and dismissed_starters stays empty.
        let restarted = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("restart state");
        assert_eq!(restarted.inner.assets.read().await.len(), 51);
        assert!(restarted.inner.dismissed_starters.read().await.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn restore_starter_assets_does_not_overwrite_concurrent_save_asset() {
        let dir = std::env::temp_dir().join(format!(
            "solaris_restore_concurrent_save_{}",
            uuid::Uuid::new_v4()
        ));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");
        let app = build_router(state.clone());

        // Delete all 30 starters so restore_starter_assets has all 30 to stage.
        let starters = solaris_core_ir::starter_code_assets();
        assert_eq!(starters.len(), 30);
        for starter in &starters {
            state
                .delete_asset(&starter.id)
                .await
                .expect("delete starter");
        }

        let target_id = "stat-card-solar";
        let custom_asset = solaris_core_ir::SavedCodeAsset {
            id: target_id.to_string(),
            name: "Concurrent Custom Stat Card".to_string(),
            category: "cards".to_string(),
            tags: vec!["custom".to_string()],
            props_schema: serde_json::json!({}),
            default_props: serde_json::json!({}),
            html_source: "<!doctype html><html><body><div>Custom Saved Version</div></body></html>"
                .to_string(),
            default_duration_sec: 4.0,
            created_at: Utc::now(),
        };

        // Hold asset_persist_lock so save_asset queues first, then restore_starter_assets
        // stages all 30 starters off-lock (including a stale stat-card-solar .tmp) and
        // queues behind save_asset.
        let hold = state.inner.asset_persist_lock.lock().await;

        let app_save = app.clone();
        let save_body = serde_json::to_string(&custom_asset).unwrap();
        let save_task = tokio::spawn(async move {
            app_save
                .oneshot(
                    HttpRequest::builder()
                        .method("POST")
                        .uri("/api/v1/assets")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(save_body))
                        .unwrap(),
                )
                .await
                .unwrap()
        });

        // Give save_asset time to pass validation/lint and park on asset_persist_lock.
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;

        let app_restore = app.clone();
        let restore_task = tokio::spawn(async move {
            app_restore
                .oneshot(
                    HttpRequest::builder()
                        .method("POST")
                        .uri("/api/v1/assets/restore-starters")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap()
        });

        // Wait until restore_starter_assets has staged a .tmp file for stat-card-solar off-lock.
        let assets_dir = dir.join("assets");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut saw_staged_tmp = false;
        while std::time::Instant::now() < deadline {
            let found = std::fs::read_dir(&assets_dir)
                .expect("read assets dir")
                .flatten()
                .any(|e| {
                    e.file_name().to_str().is_some_and(|n| {
                        n.starts_with(&format!(".{target_id}.json.")) && n.ends_with(".tmp")
                    })
                });
            if found {
                saw_staged_tmp = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert!(
            saw_staged_tmp,
            "restore_starter_assets must stage .tmp files off-lock before acquiring asset_persist_lock"
        );

        // Release the lock: save_asset runs first, then restore_starter_assets re-checks
        // state.inner.assets and must skip stat-card-solar and discard its stale .tmp.
        drop(hold);

        let save_res = save_task.await.expect("join save_task");
        assert_eq!(save_res.status(), StatusCode::OK);

        let restore_res = restore_task.await.expect("join restore_task");
        assert_eq!(restore_res.status(), StatusCode::OK);
        let restore_body = axum::body::to_bytes(restore_res.into_body(), usize::MAX)
            .await
            .unwrap();
        let restore_json: serde_json::Value = serde_json::from_slice(&restore_body).unwrap();
        assert_eq!(restore_json["restored_count"], 29);
        assert_eq!(restore_json["assets"].as_array().unwrap().len(), 30);

        // In-memory and on-disk asset must remain the concurrent save_asset version.
        let in_mem = state
            .inner
            .assets
            .read()
            .await
            .get(target_id)
            .cloned()
            .expect("target asset present");
        assert_eq!(in_mem.name, "Concurrent Custom Stat Card");
        assert!(in_mem.html_source.contains("Custom Saved Version"));

        let on_disk_raw =
            std::fs::read_to_string(assets_dir.join(format!("{target_id}.json"))).unwrap();
        let on_disk: solaris_core_ir::SavedCodeAsset = serde_json::from_str(&on_disk_raw).unwrap();
        assert_eq!(on_disk.name, "Concurrent Custom Stat Card");
        assert!(on_disk.html_source.contains("Custom Saved Version"));

        // Zero .tmp files left behind (the skipped stale starter .tmp was deleted).
        let remaining_tmps = std::fs::read_dir(&assets_dir)
            .expect("read assets dir")
            .flatten()
            .filter(|e| e.file_name().to_str().is_some_and(|n| n.ends_with(".tmp")))
            .count();
        assert_eq!(remaining_tmps, 0);

        // Restart persistence confirms custom asset and all 29 restored starters survive.
        let restarted = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("restart state");
        assert_eq!(restarted.inner.assets.read().await.len(), 30);
        assert_eq!(
            restarted
                .inner
                .assets
                .read()
                .await
                .get(target_id)
                .unwrap()
                .name,
            "Concurrent Custom Stat Card"
        );
        assert!(restarted.inner.dismissed_starters.read().await.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn batch_ops_validate_every_sub_command() {
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: std::env::temp_dir()
                .join(format!("solaris_srv_batch_validate_{}", std::process::id())),
            ..ServerConfig::default()
        })
        .expect("init state");
        let bad = TimelineCommand::Batch {
            commands: vec![TimelineCommand::PlaceGfx {
                track_id: "g1".into(),
                clip_id: "evil".into(),
                label: "Evil".into(),
                start_sec: 0.0,
                duration_sec: 1.0,
                gfx: solaris_core_ir::GfxInstance {
                    asset_id: None,
                    props: serde_json::json!({}),
                    inline_html: Some(
                        "<script src=\"https://evil.test/x.js\"></script>"
                            .to_string()
                            .into(),
                    ),
                    motion_assertions: Vec::new(),
                },
            }],
            summary: None,
        };
        assert!(state.validate_timeline_command(&bad).await.is_err());
        let empty = TimelineCommand::Batch {
            commands: vec![],
            summary: None,
        };
        assert!(state.validate_timeline_command(&empty).await.is_err());
        let _ = std::fs::remove_dir_all(&state.inner.workspace_dir);
    }

    #[tokio::test]
    async fn export_resolves_media_paths_and_blocks_external_reads_when_confined() {
        let dir =
            std::env::temp_dir().join(format!("solaris_srv_export_confine_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            allow_external_media_reads: false,
            ..ServerConfig::default()
        })
        .expect("init state");
        let app = build_router(state.clone());

        let create_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/projects")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"name":"confine_export"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_res.status(), StatusCode::CREATED);
        let created: Project = serde_json::from_slice(
            &axum::body::to_bytes(create_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        // AddMedia op rejects external SSRF / host path when allow_external_media_reads == false
        let bad_media_op = serde_json::to_string(&serde_json::json!({
            "command": TimelineCommand::AddMedia {
                asset: solaris_core_ir::MediaAsset {
                    id: "ext1".into(),
                    name: "secret.mp4".into(),
                    kind: solaris_core_ir::MediaKind::Video,
                    role_hint: "a_roll".into(),
                    path: "http://169.254.169.254/latest/meta-data/".into(),
                    added_at: Utc::now(),
                    intelligence: std::sync::Arc::new(solaris_core_ir::MediaIntelligenceManifest::default()),
                }
            },
            "meta": { "agent_id": "user", "role": "user" }
        }))
        .unwrap();
        let bad_media_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/ops", created.id))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(bad_media_op))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_media_res.status(), StatusCode::FORBIDDEN);

        // Even if a persisted project contains an external path referenced by a clip,
        // export resolves every media_pool path through AssetStorage and fails with 403 before FFmpeg runs.
        {
            let mut guard = state.inner.projects.write().await;
            let engine = guard.get_mut(&created.id).unwrap();
            engine
                .apply(
                    TimelineCommand::AddMedia {
                        asset: solaris_core_ir::MediaAsset {
                            id: "ext_legacy".into(),
                            name: "outside.mp4".into(),
                            kind: solaris_core_ir::MediaKind::Video,
                            role_hint: "a_roll".into(),
                            path: "/etc/hosts".into(),
                            added_at: Utc::now(),
                            intelligence: std::sync::Arc::new(
                                solaris_core_ir::MediaIntelligenceManifest::default(),
                            ),
                        },
                    },
                    solaris_core_ir::CommandMeta::default(),
                )
                .unwrap();
            engine
                .apply(
                    TimelineCommand::PlaceClip {
                        track_id: "v1".into(),
                        clip: Clip {
                            id: "c_ext".into(),
                            label: "External".into(),
                            start_sec: 0.0,
                            duration_sec: 2.0,
                            source_in_sec: 0.0,
                            transform: Transform2D::default(),
                            audio: AudioSettings::default(),
                            payload: ClipKind::Media {
                                media_id: "ext_legacy".into(),
                                ken_burns: false,
                            },
                            transition_in: None,
                            playback_rate: None,
                            speed_ramp: None,
                        },
                    },
                    solaris_core_ir::CommandMeta::default(),
                )
                .unwrap();
        }

        let blocked_export = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/export", created.id))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"format":"mp4","quality":"standard","target_lufs":-14.0}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(blocked_export.status(), StatusCode::FORBIDDEN);

        // Workspace-confined media path resolves cleanly and allows export enqueue
        let safe_rel = state
            .inner
            .storage
            .save_bytes("projects/test/clip.mp4", b"fake-mp4-bytes")
            .expect("store workspace media")
            .to_string_lossy()
            .to_string();
        {
            let mut guard = state.inner.projects.write().await;
            let engine = guard.get_mut(&created.id).unwrap();
            engine
                .apply(
                    TimelineCommand::DeleteClip {
                        track_id: "v1".into(),
                        clip_id: "c_ext".into(),
                    },
                    solaris_core_ir::CommandMeta::default(),
                )
                .unwrap();
            engine
                .apply(
                    TimelineCommand::AddMedia {
                        asset: solaris_core_ir::MediaAsset {
                            id: "safe1".into(),
                            name: "clip.mp4".into(),
                            kind: solaris_core_ir::MediaKind::Video,
                            role_hint: "a_roll".into(),
                            path: safe_rel,
                            added_at: Utc::now(),
                            intelligence: std::sync::Arc::new(
                                solaris_core_ir::MediaIntelligenceManifest::default(),
                            ),
                        },
                    },
                    solaris_core_ir::CommandMeta::default(),
                )
                .unwrap();
            engine
                .apply(
                    TimelineCommand::PlaceClip {
                        track_id: "v1".into(),
                        clip: Clip {
                            id: "c_safe".into(),
                            label: "Safe".into(),
                            start_sec: 0.0,
                            duration_sec: 2.0,
                            source_in_sec: 0.0,
                            transform: Transform2D::default(),
                            audio: AudioSettings::default(),
                            payload: ClipKind::Media {
                                media_id: "safe1".into(),
                                ken_burns: false,
                            },
                            transition_in: None,
                            playback_rate: None,
                            speed_ramp: None,
                        },
                    },
                    solaris_core_ir::CommandMeta::default(),
                )
                .unwrap();
        }

        let allowed_export = app
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/export", created.id))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"format":"mp4","quality":"standard","target_lufs":-14.0}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(allowed_export.status(), StatusCode::ACCEPTED);

        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn ws_connect(addr: std::net::SocketAddr) -> tokio::net::TcpStream {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "GET /api/v1/ws HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: solaris.v1\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut header_buf = Vec::new();
        let mut byte = [0u8; 1];
        while !header_buf.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).await.unwrap();
            header_buf.push(byte[0]);
        }
        let header_text = String::from_utf8_lossy(&header_buf);
        assert!(
            header_text.starts_with("HTTP/1.1 101"),
            "expected 101 Switching Protocols, got: {header_text}"
        );
        stream
    }

    async fn ws_read_frame(stream: &mut tokio::net::TcpStream) -> (u8, Vec<u8>) {
        use tokio::io::AsyncReadExt;
        let mut hdr = [0u8; 2];
        stream.read_exact(&mut hdr).await.unwrap();
        let opcode = hdr[0] & 0x0f;
        let mut len = (hdr[1] & 0x7f) as usize;
        if len == 126 {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext).await.unwrap();
            len = u16::from_be_bytes(ext) as usize;
        } else if len == 127 {
            let mut ext = [0u8; 8];
            stream.read_exact(&mut ext).await.unwrap();
            len = u64::from_be_bytes(ext) as usize;
        }
        let mut payload = vec![0u8; len];
        if len > 0 {
            stream.read_exact(&mut payload).await.unwrap();
        }
        (opcode, payload)
    }

    #[tokio::test]
    async fn websocket_handles_events_lag_and_clean_close() {
        use tokio::io::AsyncWriteExt;

        let dir = std::env::temp_dir().join(format!("solaris_srv_ws_lag_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");
        let router = build_router(state.clone());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        // 1. Connect normal client, receive broadcast event, send masked Close frame
        let mut client_a = ws_connect(addr).await;
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        state.emit(solaris_core_ir::EngineEvent::CursorPulse {
            project_id: "p_ws".into(),
            agent_id: "razor-01".into(),
            role: solaris_core_ir::AgentRole::Razor,
            ui_anchor: "timeline.track.v1".into(),
            label: "Inspecting hook".into(),
        });
        let (op_a, payload_a) = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            ws_read_frame(&mut client_a),
        )
        .await
        .expect("ws event frame timeout");
        assert_eq!(op_a, 0x1, "expected text frame");
        assert!(String::from_utf8_lossy(&payload_a).contains("Inspecting hook"));

        // Send masked RFC 6455 Close frame (FIN=1, opcode=0x8, MASK=1, len=0, mask=0)
        client_a
            .write_all(&[0x88, 0x80, 0x00, 0x00, 0x00, 0x00])
            .await
            .unwrap();
        drop(client_a);

        // 2. Connect slow client, flood >2048 broadcast events to trigger RecvError::Lagged,
        //    and confirm server emits a WebSocket Close frame cleanly.
        let mut client_b = ws_connect(addr).await;
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        for i in 0..2500 {
            state.emit(solaris_core_ir::EngineEvent::CursorPulse {
                project_id: "p_ws".into(),
                agent_id: "caps-01".into(),
                role: solaris_core_ir::AgentRole::Caps,
                ui_anchor: "timeline.track.t1".into(),
                label: format!("burst-{i}"),
            });
        }
        let mut saw_close = false;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(
                std::time::Duration::from_millis(500),
                ws_read_frame(&mut client_b),
            )
            .await
            {
                Ok((0x8, _)) => {
                    saw_close = true;
                    break;
                }
                Ok(_) => continue,
                Err(_) => break,
            }
        }
        assert!(
            saw_close,
            "expected server to send WebSocket Close frame on broadcast lag"
        );

        server_task.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn websocket_closes_gracefully_on_shutdown_cancel() {
        let dir =
            std::env::temp_dir().join(format!("solaris_srv_ws_shutdown_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");
        let router = build_router(state.clone());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let shutdown = state.inner.shutdown.clone();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    shutdown.cancelled().await;
                })
                .await;
        });

        let mut client = ws_connect(addr).await;
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        state.inner.shutdown.cancel();

        let (op, _) = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            ws_read_frame(&mut client),
        )
        .await
        .expect("expected Close frame immediately upon shutdown.cancel()");
        assert_eq!(op, 0x8, "expected WebSocket Close frame");

        drop(client);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), server_task)
            .await
            .expect("server should shut down cleanly after WS closes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn dns_rebinding_csrf_content_type_and_logout_revokes_tickets() {
        let (app, dir) = test_app("sec_wave2", Some("secret-wave2-token"));

        // 1. DNS rebinding Host rejected on API and WS
        let bad_host_api = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/projects")
                    .header(header::HOST, "attacker.example:41731")
                    .header(header::AUTHORIZATION, "Bearer secret-wave2-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_host_api.status(), StatusCode::FORBIDDEN);

        let bad_host_ws = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/ws")
                    .header(header::HOST, "attacker.example:41731")
                    .header(header::AUTHORIZATION, "Bearer secret-wave2-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_host_ws.status(), StatusCode::FORBIDDEN);

        // 2. Cross-site Origin rejected on state-changing API routes
        let bad_origin_post = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/projects")
                    .header(header::AUTHORIZATION, "Bearer secret-wave2-token")
                    .header(header::ORIGIN, "https://evil.example")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"name":"csrf"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_origin_post.status(), StatusCode::FORBIDDEN);

        // 3. Create project, then test 415 Unsupported Media Type for text/plain on import_media & brand media
        let create_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/projects")
                    .header(header::AUTHORIZATION, "Bearer secret-wave2-token")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"name":"ct_check"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_res.status(), StatusCode::CREATED);
        let created: Project = serde_json::from_slice(
            &axum::body::to_bytes(create_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        let bad_ct_media = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/media/import", created.id))
                    .header(header::AUTHORIZATION, "Bearer secret-wave2-token")
                    .header(header::CONTENT_TYPE, "text/plain")
                    .body(Body::from(r#"{"paths":[]}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_ct_media.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);

        let bad_ct_brand = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/brands/solaris-default/media")
                    .header(header::AUTHORIZATION, "Bearer secret-wave2-token")
                    .header(header::CONTENT_TYPE, "text/plain")
                    .body(Body::from(r#"{"paths":[]}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_ct_brand.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);

        // 4. Session login -> register GFX sandbox -> verify ticket works -> logout -> verify ticket revoked
        let sess_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/auth/session")
                    .header(header::AUTHORIZATION, "Bearer secret-wave2-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(sess_res.status(), StatusCode::OK);
        let cookie_pair = sess_res
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let sess_json: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(sess_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        let ticket = sess_json["media_ticket"].as_str().unwrap().to_string();

        let sb_post = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/gfx/sandbox")
                    .header(header::COOKIE, &cookie_pair)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"html":"<!doctype html><html><body><div>Solaris</div></body></html>"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(sb_post.status(), StatusCode::OK);
        let sb_json: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(sb_post.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        let sb_path = sb_json["path"].as_str().unwrap().to_string();
        let sb_token = sb_json["token"].as_str().unwrap().to_string();
        assert!(!sb_token.is_empty());

        // Unauthenticated GET to sandbox fails
        let sb_unauth = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri(&sb_path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(sb_unauth.status(), StatusCode::UNAUTHORIZED);

        // General media_ticket is rejected on the GFX sandbox route
        let sb_with_media_ticket = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri(format!("{sb_path}?ticket={ticket}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(sb_with_media_ticket.status(), StatusCode::UNAUTHORIZED);

        // Authenticated GET via ?token=<sandbox_token> succeeds with strict sandbox CSP
        let sb_get = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri(format!("{sb_path}?token={sb_token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(sb_get.status(), StatusCode::OK);
        assert_eq!(
            sb_get
                .headers()
                .get(header::CONTENT_SECURITY_POLICY)
                .unwrap(),
            "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src data:; font-src 'self' http://127.0.0.1:* data: blob:; sandbox allow-scripts"
        );
        assert_eq!(
            sb_get
                .headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .unwrap(),
            "nosniff"
        );

        // Logout revokes session AND linked media_ticket + sandbox tokens, and sets Secure when X-Forwarded-Proto: https
        let logout = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("DELETE")
                    .uri("/api/v1/auth/session")
                    .header(header::COOKIE, &cookie_pair)
                    .header("x-forwarded-proto", "https")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(logout.status(), StatusCode::NO_CONTENT);
        let clear_cookie = logout
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(clear_cookie.contains("Max-Age=0"));
        assert!(clear_cookie.contains("; Secure"));

        // Sandbox token issued by that session is now immediately invalid
        let sb_after_logout = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri(format!("{sb_path}?token={sb_token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(sb_after_logout.status(), StatusCode::UNAUTHORIZED);

        // Media ticket issued by that session is also immediately invalid
        let export_after_logout = app
            .oneshot(
                HttpRequest::builder()
                    .uri(format!(
                        "/api/v1/exports/nonexistent/download?ticket={ticket}"
                    ))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(export_after_logout.status(), StatusCode::UNAUTHORIZED);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn patch_project_metadata_and_delete_media_routes() {
        let (app, dir) = test_app("meta_del_media", None);

        let create_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/projects")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"name":"Initial Name","prompt":"Old prompt"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_res.status(), StatusCode::CREATED);
        let created: Project = serde_json::from_slice(
            &axum::body::to_bytes(create_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        // PATCH metadata updates name & prompt and increments revision
        let patch_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("PATCH")
                    .uri(format!("/api/v1/projects/{}", created.id))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"name":"  Renamed Edit  ","prompt":"New brief"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(patch_res.status(), StatusCode::OK);
        let patched: Project = serde_json::from_slice(
            &axum::body::to_bytes(patch_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(patched.name, "Renamed Edit");
        assert_eq!(patched.prompt, "New brief");
        assert!(patched.revision > created.revision);

        // Blank name rejected with 400
        let bad_patch = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("PATCH")
                    .uri(format!("/api/v1/projects/{}", created.id))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"name":"   "}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_patch.status(), StatusCode::BAD_REQUEST);

        // Create an uploaded file inside workspace uploads/ and import it, then DELETE it
        let upload_dir = dir.join("uploads").join(&created.id);
        std::fs::create_dir_all(&upload_dir).unwrap();
        let media_file = upload_dir.join("sample.mp4");
        std::fs::write(&media_file, b"fake-video-bytes").unwrap();

        let imp_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/media/import", created.id))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "paths": [{ "path": media_file.to_string_lossy() }]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(imp_res.status(), StatusCode::OK);
        let imported: Vec<solaris_core_ir::MediaAsset> = serde_json::from_slice(
            &axum::body::to_bytes(imp_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(imported.len(), 1);
        let mid = imported[0].id.clone();

        let del_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("DELETE")
                    .uri(format!("/api/v1/projects/{}/media/{mid}", created.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_res.status(), StatusCode::OK);
        let after_del: Project = serde_json::from_slice(
            &axum::body::to_bytes(del_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(after_del.media_pool.is_empty());
        assert!(
            media_file.exists(),
            "uploaded file should remain on disk while RemoveMedia is undoable"
        );

        let del_proj_res = app
            .oneshot(
                HttpRequest::builder()
                    .method("DELETE")
                    .uri(format!("/api/v1/projects/{}", created.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_proj_res.status(), StatusCode::NO_CONTENT);
        assert!(
            !media_file.exists(),
            "uploaded file should be deleted when project is deleted"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_flate_compressed_pdf_streams() {
        use flate2::Compression;
        use flate2::write::ZlibEncoder;
        use std::io::Write;

        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(b"BT /F1 12 Tf (Solaris Compressed Brief) Tj ET")
            .unwrap();
        let compressed = enc.finish().unwrap();

        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n1 0 obj\n<< /Filter /FlateDecode >>\nstream\n");
        pdf.extend_from_slice(&compressed);
        pdf.extend_from_slice(b"\nendstream\nendobj\n%%EOF");

        let extracted = crate::backend::extract_pdf_text(&pdf);
        assert!(
            extracted.contains("Solaris Compressed Brief"),
            "expected decompressed text, got: {extracted:?}"
        );
    }

    #[tokio::test]
    async fn logs_endpoint_lists_filters_redacts_secrets_and_clears() {
        let dir = std::env::temp_dir().join(format!("solaris_srv_logs_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        state.push_log(solaris_core_ir::LogEntry {
            id: "log-1".to_string(),
            timestamp: Utc::now(),
            level: solaris_core_ir::LogLevel::Error,
            source: "openrouter".to_string(),
            project_id: Some("proj-a".to_string()),
            run_id: Some("run-1".to_string()),
            agent_id: Some("director-01".to_string()),
            message: "Key sk-or-v1-secret123456 failed with Bearer tok_999".to_string(),
            details: Some("raw payload with sk-or-v1-anothersecret".to_string()),
        });
        state.push_log(solaris_core_ir::LogEntry {
            id: "log-2".to_string(),
            timestamp: Utc::now(),
            level: solaris_core_ir::LogLevel::Info,
            source: "swarm".to_string(),
            project_id: Some("proj-b".to_string()),
            run_id: None,
            agent_id: None,
            message: "Other project info".to_string(),
            details: None,
        });

        let app = build_router(state);

        let res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/logs?project_id=proj-a")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let items: Vec<solaris_core_ir::LogEntry> = serde_json::from_slice(
            &axum::body::to_bytes(res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(items.len(), 1);
        assert!(!items[0].message.contains("secret123456"));
        assert!(!items[0].message.contains("tok_999"));
        assert!(items[0].message.contains("<redacted-key>"));
        assert!(items[0].message.contains("Bearer <redacted>"));
        assert!(
            !items[0]
                .details
                .as_deref()
                .unwrap()
                .contains("anothersecret")
        );

        let del = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("DELETE")
                    .uri("/api/v1/logs?project_id=proj-a")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del.status(), StatusCode::NO_CONTENT);

        let after = app
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/logs?project_id=proj-a")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let remaining: Vec<solaris_core_ir::LogEntry> = serde_json::from_slice(
            &axum::body::to_bytes(after.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(remaining.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn agent_plan_endpoint_generates_custom_plan_and_validates_prompt() {
        let dir = std::env::temp_dir().join(format!("solaris_srv_plan_{}", uuid::Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");
        let app = build_router(state);

        // Empty prompt rejected with 400
        let bad = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/agent/plan")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"prompt":"   "}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

        // Valid prompt returns a structured, skill-grounded creative plan
        let ok = app
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/agent/plan")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"prompt":"Create a 22s 16:9 kinetic launch video for a Rust compiler","aspect_preset":"landscape16x9"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(ok.into_body(), usize::MAX)
            .await
            .unwrap();
        let plan: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(plan["production_mode"], "programmatic");
        assert!(plan["beats"].as_array().is_some_and(|b| !b.is_empty()));
        assert!(
            plan["skills_consulted"]
                .as_array()
                .is_some_and(|s| s.iter().any(|v| v == "director-core"))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn relative_workspace_dir_export_download_succeeds_without_doubling_path() {
        struct DirGuard(PathBuf);
        impl Drop for DirGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let rel_name = format!("solaris_rel_export_{}", uuid::Uuid::new_v4().simple());
        let rel_dir = PathBuf::from("target").join(&rel_name);
        let _guard = DirGuard(rel_dir.clone());

        let state = AppState::initialize(&ServerConfig {
            workspace_dir: rel_dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state with relative workspace_dir");
        assert!(
            state.inner.workspace_dir.is_absolute(),
            "AppState::initialize must canonicalize relative workspace_dir"
        );

        let export_file = state
            .inner
            .workspace_dir
            .join("exports")
            .join("render_cbd42a1d.mp4");
        let payload = b"solaris-rendered-mp4-bytes";
        std::fs::write(&export_file, payload).unwrap();

        let synced_path = state
            .inner
            .storage
            .sync_file("exports/render_cbd42a1d.mp4", &export_file)
            .expect("sync export file");
        let job_id = uuid::Uuid::new_v4().to_string();
        state.inner.export_jobs.write().await.insert(
            job_id.clone(),
            solaris_core_ir::ExportJobStatus {
                id: job_id.clone(),
                project_id: "proj-rel".to_string(),
                state: solaris_core_ir::ExportState::Completed,
                progress: 1.0,
                stage_label: "Export complete".to_string(),
                output_path: Some(synced_path),
                error: None,
                updated_at: Utc::now(),
            },
        );

        let app = build_router(state.clone());
        let resp = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri(format!("/api/v1/exports/{job_id}/download"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let disp = resp
            .headers()
            .get(header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(disp.contains("render_cbd42a1d.mp4"), "got {disp}");
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), payload);

        // Also verify a legacy job with redundant `<root_name>/exports/...` relative path still downloads.
        let legacy_job_id = uuid::Uuid::new_v4().to_string();
        state.inner.export_jobs.write().await.insert(
            legacy_job_id.clone(),
            solaris_core_ir::ExportJobStatus {
                id: legacy_job_id.clone(),
                project_id: "proj-rel".to_string(),
                state: solaris_core_ir::ExportState::Completed,
                progress: 1.0,
                stage_label: "Export complete".to_string(),
                output_path: Some(format!("{rel_name}/exports/render_cbd42a1d.mp4")),
                error: None,
                updated_at: Utc::now(),
            },
        );
        let legacy_resp = app
            .oneshot(
                HttpRequest::builder()
                    .uri(format!("/api/v1/exports/{legacy_job_id}/download"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(legacy_resp.status(), StatusCode::OK);
        let legacy_body = axum::body::to_bytes(legacy_resp.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(legacy_body.as_ref(), payload);
    }

    #[tokio::test]
    async fn delete_project_removes_state_file_and_uploads() {
        let (app, dir) = test_app("delete_project", None);

        let create_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/projects")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"name":"temp_project"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_res.status(), StatusCode::CREATED);
        let created: Project = serde_json::from_slice(
            &axum::body::to_bytes(create_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        let project_json = dir.join("projects").join(format!("{}.json", created.id));
        assert!(project_json.exists());
        let uploads_dir = dir.join("uploads").join(&created.id);
        std::fs::create_dir_all(&uploads_dir).unwrap();
        std::fs::write(uploads_dir.join("clip.mp4"), b"dummy").unwrap();

        let del_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("DELETE")
                    .uri(format!("/api/v1/projects/{}", created.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_res.status(), StatusCode::NO_CONTENT);
        assert!(!project_json.exists());
        assert!(!uploads_dir.exists());

        let get_after = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri(format!("/api/v1/projects/{}", created.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get_after.status(), StatusCode::NOT_FOUND);

        let del_again = app
            .oneshot(
                HttpRequest::builder()
                    .method("DELETE")
                    .uri(format!("/api/v1/projects/{}", created.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_again.status(), StatusCode::NOT_FOUND);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn gfx_sandbox_token_is_scoped_and_rejected_on_media_export_and_ws_routes() {
        let (app, dir) = test_app("sandbox_token_scope", Some("secret-scope-token"));

        // Register two distinct GFX sandboxes
        let sb1_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/gfx/sandbox")
                    .header(header::AUTHORIZATION, "Bearer secret-scope-token")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"html":"<div>Sandbox One</div>"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(sb1_res.status(), StatusCode::OK);
        let sb1: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(sb1_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        let sb1_path = sb1["path"].as_str().unwrap();
        let sb1_token = sb1["token"].as_str().unwrap();

        let sb2_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/gfx/sandbox")
                    .header(header::AUTHORIZATION, "Bearer secret-scope-token")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"html":"<div>Sandbox Two</div>"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(sb2_res.status(), StatusCode::OK);
        let sb2: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(sb2_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        let sb2_path = sb2["path"].as_str().unwrap();

        // Matching sandbox token works for sandbox 1
        let ok_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri(format!("{sb1_path}?token={sb1_token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok_res.status(), StatusCode::OK);

        // Sandbox 1 token is rejected for sandbox 2
        let cross_sandbox = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri(format!("{sb2_path}?token={sb1_token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(cross_sandbox.status(), StatusCode::UNAUTHORIZED);

        // Sandbox token is rejected with 401 on export download, media stream, and WebSocket routes
        for uri in [
            format!("/api/v1/exports/nonexistent-probe/download?ticket={sb1_token}"),
            format!(
                "/api/v1/projects/nonexistent-proj/media/nonexistent-media/stream?ticket={sb1_token}"
            ),
            format!("/api/v1/ws?ticket={sb1_token}"),
        ] {
            let res = app
                .clone()
                .oneshot(
                    HttpRequest::builder()
                        .uri(&uri)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                res.status(),
                StatusCode::UNAUTHORIZED,
                "expected 401 for sandbox token on {uri}"
            );
        }

        // Sandbox token is also rejected via Sec-WebSocket-Protocol subprotocol
        let ws_proto = app
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/ws")
                    .header(
                        header::SEC_WEBSOCKET_PROTOCOL,
                        format!("solaris.v1, solaris.ticket.{sb1_token}"),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ws_proto.status(), StatusCode::UNAUTHORIZED);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn gfx_sandbox_allows_tokenless_access_on_loopback_without_auth_token() {
        let (app, dir) = test_app("sandbox_loopback_no_auth", None);

        let sb_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/gfx/sandbox")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"html":"<div>Loopback Sandbox</div>"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(sb_res.status(), StatusCode::OK);
        let sb: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(sb_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        let sb_path = sb["path"].as_str().unwrap();

        let get_no_token = app
            .oneshot(
                HttpRequest::builder()
                    .uri(sb_path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get_no_token.status(), StatusCode::OK);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn serve_static_ui_emits_frame_src_and_frame_ancestors_csp_on_html() {
        let dir = std::env::temp_dir().join(format!(
            "solaris_static_csp_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let static_dir = dir.join("dist");
        std::fs::create_dir_all(static_dir.join("assets")).unwrap();
        std::fs::write(
            static_dir.join("index.html"),
            "<!doctype html><html></html>",
        )
        .unwrap();
        std::fs::write(
            static_dir.join("assets").join("app.js"),
            "console.log('ok');",
        )
        .unwrap();

        let cfg = ServerConfig {
            workspace_dir: dir.clone(),
            static_dir: Some(static_dir),
            ..ServerConfig::default()
        };
        let state = AppState::initialize(&cfg).expect("init state");
        let app = build_router(state);

        let html_res = app
            .clone()
            .oneshot(HttpRequest::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(html_res.status(), StatusCode::OK);
        let csp = html_res
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .expect("HTML response must include Content-Security-Policy")
            .to_str()
            .unwrap();
        assert!(csp.contains("frame-src 'self'"), "unexpected CSP: {csp}");
        assert!(
            csp.contains("frame-ancestors 'self'"),
            "unexpected CSP: {csp}"
        );

        let js_res = app
            .oneshot(
                HttpRequest::builder()
                    .uri("/assets/app.js")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(js_res.status(), StatusCode::OK);
        assert!(
            js_res
                .headers()
                .get(header::CONTENT_SECURITY_POLICY)
                .is_none(),
            "non-HTML assets should not emit HTML frame-src CSP"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn non_loopback_gates_dev_cors_origins_while_loopback_and_explicit_work() {
        let non_loopback_dir = std::env::temp_dir().join(format!(
            "solaris_srv_non_loopback_cors_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&non_loopback_dir);
        let non_loopback_state = AppState::initialize(&ServerConfig {
            host: "0.0.0.0".to_string(),
            workspace_dir: non_loopback_dir.clone(),
            auth_token: Some("remote-secret-token".to_string()),
            cors_origins: Vec::new(),
            ..ServerConfig::default()
        })
        .expect("init non-loopback state");
        assert!(!non_loopback_state.inner.is_loopback);
        assert!(effective_allowed_origins(&non_loopback_state).is_empty());
        let non_loopback_app = build_router(non_loopback_state);

        // 1. Preflight OPTIONS from dev origin emits no Access-Control-Allow-Origin
        let preflight_res = non_loopback_app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("OPTIONS")
                    .uri("/api/v1/projects")
                    .header(header::ORIGIN, "http://localhost:5173")
                    .header("access-control-request-method", "POST")
                    .header("access-control-request-headers", "content-type")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(
            preflight_res
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none(),
            "non-loopback preflight must not allow dev origin"
        );

        // 2. POST /api/v1/projects with dev origin returns 403 Forbidden (before auth check)
        let post_no_auth = non_loopback_app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/projects")
                    .header(header::ORIGIN, "http://localhost:5173")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"name":"blocked"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(post_no_auth.status(), StatusCode::FORBIDDEN);

        let post_with_auth = non_loopback_app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/projects")
                    .header(header::ORIGIN, "http://localhost:5173")
                    .header(header::AUTHORIZATION, "Bearer remote-secret-token")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"name":"blocked"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(post_with_auth.status(), StatusCode::FORBIDDEN);

        // 3. GET /api/v1/ws with dev origin returns 403 Forbidden
        let ws_res = non_loopback_app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/ws")
                    .header(header::ORIGIN, "http://localhost:5173")
                    .header(header::AUTHORIZATION, "Bearer remote-secret-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ws_res.status(), StatusCode::FORBIDDEN);

        // 4. POST and DELETE /mcp with dev origin return 403 Forbidden
        let mcp_post_res = non_loopback_app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header(header::ORIGIN, "http://localhost:5173")
                    .header(header::AUTHORIZATION, "Bearer remote-secret-token")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(mcp_post_res.status(), StatusCode::FORBIDDEN);

        let mcp_delete_res = non_loopback_app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("DELETE")
                    .uri("/mcp")
                    .header(header::ORIGIN, "http://localhost:5173")
                    .header(header::AUTHORIZATION, "Bearer remote-secret-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(mcp_delete_res.status(), StatusCode::FORBIDDEN);

        // 5. Same-origin request matching Host header still succeeds on non-loopback
        let same_origin_res = non_loopback_app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/projects")
                    .header(header::HOST, "studio.example.com")
                    .header(header::ORIGIN, "https://studio.example.com")
                    .header(header::AUTHORIZATION, "Bearer remote-secret-token")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"name":"same_origin_ok"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(same_origin_res.status(), StatusCode::CREATED);

        // 6. Explicit SOLARIS_CORS_ORIGINS on non-loopback allows only configured origins
        let explicit_dir =
            std::env::temp_dir().join(format!("solaris_srv_explicit_cors_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&explicit_dir);
        let explicit_state = AppState::initialize(&ServerConfig {
            host: "0.0.0.0".to_string(),
            workspace_dir: explicit_dir.clone(),
            auth_token: Some("remote-secret-token".to_string()),
            cors_origins: vec!["https://studio.example.com".to_string()],
            ..ServerConfig::default()
        })
        .expect("init explicit cors state");
        assert_eq!(
            effective_allowed_origins(&explicit_state),
            vec!["https://studio.example.com".to_string()]
        );
        let explicit_app = build_router(explicit_state);

        let explicit_preflight = explicit_app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("OPTIONS")
                    .uri("/api/v1/projects")
                    .header(header::ORIGIN, "https://studio.example.com")
                    .header("access-control-request-method", "POST")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            explicit_preflight
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .and_then(|v| v.to_str().ok()),
            Some("https://studio.example.com")
        );

        let explicit_dev_post = explicit_app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/projects")
                    .header(header::ORIGIN, "http://localhost:5173")
                    .header(header::AUTHORIZATION, "Bearer remote-secret-token")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"name":"blocked"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(explicit_dev_post.status(), StatusCode::FORBIDDEN);

        // 7. Loopback ServerConfig still allows DEV_CORS_ORIGINS across preflight, API, WS, and MCP
        let loopback_dir =
            std::env::temp_dir().join(format!("solaris_srv_loopback_cors_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&loopback_dir);
        let loopback_state = AppState::initialize(&ServerConfig {
            host: "127.0.0.1".to_string(),
            workspace_dir: loopback_dir.clone(),
            auth_token: Some("local-secret-token".to_string()),
            cors_origins: Vec::new(),
            ..ServerConfig::default()
        })
        .expect("init loopback state");
        assert!(loopback_state.inner.is_loopback);
        assert!(
            effective_allowed_origins(&loopback_state)
                .iter()
                .any(|o| o == "http://localhost:5173")
        );
        let loopback_app = build_router(loopback_state);

        let loopback_preflight = loopback_app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("OPTIONS")
                    .uri("/api/v1/projects")
                    .header(header::ORIGIN, "http://localhost:5173")
                    .header("access-control-request-method", "POST")
                    .header("access-control-request-headers", "content-type")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            loopback_preflight
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .and_then(|v| v.to_str().ok()),
            Some("http://localhost:5173")
        );

        let loopback_post = loopback_app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/projects")
                    .header(header::ORIGIN, "http://localhost:5173")
                    .header(header::AUTHORIZATION, "Bearer local-secret-token")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"name":"local_dev_ok"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(loopback_post.status(), StatusCode::CREATED);

        let loopback_ws = loopback_app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/ws")
                    .header(header::ORIGIN, "http://localhost:5173")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        // Passes origin guard and reaches auth check (401 rather than 403)
        assert_eq!(loopback_ws.status(), StatusCode::UNAUTHORIZED);

        let loopback_mcp = loopback_app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header(header::ORIGIN, "http://localhost:5173")
                    .header(header::AUTHORIZATION, "Bearer local-secret-token")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(loopback_mcp.status(), StatusCode::OK);

        let _ = std::fs::remove_dir_all(&non_loopback_dir);
        let _ = std::fs::remove_dir_all(&explicit_dir);
        let _ = std::fs::remove_dir_all(&loopback_dir);
    }

    #[tokio::test]
    async fn gfx_lint_route_returns_report_enforces_auth_and_bounds_body() {
        let (app, dir) = test_app("gfx_lint_auth", Some("lint-secret-token"));

        // Unauthenticated request is rejected by auth_guard
        let unauth = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/gfx/lint")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"html":"<div>hi</div>"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // Valid GFX HTML returns 200 OK matching lint_gfx_html
        let clean_html = r#"<style>@keyframes fade { from { opacity: 0; } to { opacity: 1; } }</style><div data-start="0" data-duration="2" style="color:var(--brand-ink)">Clean</div>"#;
        let expected_clean = serde_json::to_value(lint_gfx_html(clean_html)).unwrap();
        let clean_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/gfx/lint")
                    .header(header::AUTHORIZATION, "Bearer lint-secret-token")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_string(&serde_json::json!({ "html": clean_html })).unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(clean_res.status(), StatusCode::OK);
        let clean_json: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(clean_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(clean_json, expected_clean);
        assert_eq!(clean_json["valid"], true);
        assert_eq!(clean_json["errors"], serde_json::json!([]));
        assert_eq!(clean_json["warnings"], serde_json::json!([]));

        // Invalid GFX HTML returns 200 OK with valid=false, errors, warnings, and findings
        let bad_html = r#"<div data-start="0" data-duration="2" style="color:var(--brand-ink)"><script>fetch("https://evil.test");</script></div>"#;
        let expected_bad = serde_json::to_value(lint_gfx_html(bad_html)).unwrap();
        let bad_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/gfx/lint")
                    .header(header::AUTHORIZATION, "Bearer lint-secret-token")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_string(&serde_json::json!({ "html": bad_html })).unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_res.status(), StatusCode::OK);
        let bad_json: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(bad_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(bad_json, expected_bad);
        assert_eq!(bad_json["valid"], false);
        assert!(!bad_json["errors"].as_array().unwrap().is_empty());
        assert!(
            bad_json["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["code"] == "no-fetch" && f["severity"] == "error")
        );

        // Oversized HTML exceeds MAX_GFX_SANDBOX_BYTES -> 413 Payload Too Large
        let oversized_html = "a".repeat(MAX_GFX_SANDBOX_BYTES + 1);
        let oversized_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/gfx/lint")
                    .header(header::AUTHORIZATION, "Bearer lint-secret-token")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_string(&serde_json::json!({ "html": oversized_html }))
                            .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(oversized_res.status(), StatusCode::PAYLOAD_TOO_LARGE);

        // Oversized HTTP body exceeds MAX_GFX_LINT_BODY_BYTES -> 413 Payload Too Large
        let huge_body = "x".repeat(MAX_GFX_LINT_BODY_BYTES + 64);
        let huge_res = app
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/gfx/lint")
                    .header(header::AUTHORIZATION, "Bearer lint-secret-token")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(huge_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(huge_res.status(), StatusCode::PAYLOAD_TOO_LARGE);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn brand_routes_enforce_asset_storage_confinement_and_block_credentials() {
        let dir = std::env::temp_dir().join(format!(
            "solaris_srv_brand_confine_{}",
            uuid::Uuid::new_v4()
        ));
        let outside_dir = std::env::temp_dir().join(format!(
            "solaris_srv_brand_outside_{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();

        let outside_font = outside_dir.join("external_canary.ttf");
        std::fs::write(&outside_font, b"EXTERNAL-CANARY-FONT-BYTES").unwrap();
        let outside_lut = outside_dir.join("external.cube");
        std::fs::write(&outside_lut, b"LUT_3D_SIZE 2\n").unwrap();

        let creds_path = dir.join("agent_credentials.json");
        std::fs::write(
            &creds_path,
            r#"{"openrouter_api_key":"sk-or-v1-canary-secret"}"#,
        )
        .unwrap();

        let workspace_font_dir = dir.join("brands_media").join("confined-brand");
        std::fs::create_dir_all(&workspace_font_dir).unwrap();
        let workspace_font = workspace_font_dir.join("allowed.ttf");
        std::fs::write(&workspace_font, b"ALLOWED-WORKSPACE-FONT").unwrap();
        let workspace_lut = workspace_font_dir.join("allowed.cube");
        std::fs::write(&workspace_lut, b"LUT_3D_SIZE 2\n").unwrap();

        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            allow_external_media_reads: false,
            ..ServerConfig::default()
        })
        .expect("init state");
        let app = build_router(state);

        let make_brand = |id: &str, ref_path: Option<&str>, lut_path: Option<&str>| {
            let mut brand = BrandPlaybook::solaris_default();
            brand.id = id.to_string();
            brand.name = format!("Brand {id}");
            brand.default_lut = lut_path.map(str::to_string);
            if let Some(p) = ref_path {
                brand
                    .reference_media
                    .push(solaris_core_ir::BrandReferenceAsset {
                        id: "ref-1".to_string(),
                        name: "font.ttf".to_string(),
                        kind: BrandReferenceKind::Font,
                        path: p.to_string(),
                        notes: String::new(),
                        added_at: Utc::now(),
                        intelligence: solaris_core_ir::MediaIntelligenceManifest::default(),
                    });
            }
            serde_json::to_string(&brand).unwrap()
        };

        let outside_font_str = outside_font.to_string_lossy().to_string();
        let outside_lut_str = outside_lut.to_string_lossy().to_string();
        let creds_str = creds_path.to_string_lossy().to_string();
        let workspace_font_str = workspace_font.to_string_lossy().to_string();
        let workspace_lut_str = workspace_lut.to_string_lossy().to_string();

        // POST /api/v1/brands rejects external reference_media, agent_credentials.json, external default_lut, credentials default_lut, and s3:// on local storage
        for body in [
            make_brand("b-ext-ref", Some(&outside_font_str), None),
            make_brand("b-cred-ref", Some(&creds_str), None),
            make_brand("b-ext-lut", None, Some(&outside_lut_str)),
            make_brand("b-cred-lut", None, Some(&creds_str)),
            make_brand("b-s3-ref", Some("s3://bucket/font.ttf"), None),
        ] {
            let res = app
                .clone()
                .oneshot(
                    HttpRequest::builder()
                        .method("POST")
                        .uri("/api/v1/brands")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::FORBIDDEN);
        }

        // PUT /api/v1/brands/{id} enforces the exact same confinement rules
        for body in [
            make_brand("canary-brand", Some(&outside_font_str), None),
            make_brand("canary-brand", Some(&creds_str), None),
            make_brand("canary-brand", None, Some(&outside_lut_str)),
            make_brand("canary-brand", None, Some(&creds_str)),
        ] {
            let res = app
                .clone()
                .oneshot(
                    HttpRequest::builder()
                        .method("PUT")
                        .uri("/api/v1/brands/canary-brand")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::FORBIDDEN);
        }

        // Valid workspace-confined paths succeed for both POST and PUT
        let ok_post = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/brands")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(make_brand(
                        "confined-brand",
                        Some(&workspace_font_str),
                        Some(&workspace_lut_str),
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok_post.status(), StatusCode::OK);

        let ok_put = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("PUT")
                    .uri("/api/v1/brands/confined-brand")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(make_brand(
                        "confined-brand",
                        Some(&workspace_font_str),
                        Some(&workspace_lut_str),
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok_put.status(), StatusCode::OK);

        // Even with allow_external_media_reads == true, agent_credentials.json must still return 403
        let permissive_state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            allow_external_media_reads: true,
            ..ServerConfig::default()
        })
        .expect("init permissive state");
        let permissive_app = build_router(permissive_state);
        let cred_put = permissive_app
            .oneshot(
                HttpRequest::builder()
                    .method("PUT")
                    .uri("/api/v1/brands/confined-brand")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(make_brand(
                        "confined-brand",
                        Some(&creds_str),
                        None,
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(cred_put.status(), StatusCode::FORBIDDEN);

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&outside_dir);
    }

    #[tokio::test]
    async fn qa_and_compare_reference_enforce_confinement_on_legacy_brand_json() {
        use base64::Engine as _;

        let dir =
            std::env::temp_dir().join(format!("solaris_srv_qa_confine_{}", uuid::Uuid::new_v4()));
        let outside_dir =
            std::env::temp_dir().join(format!("solaris_srv_qa_outside_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("brands")).unwrap();
        std::fs::create_dir_all(dir.join("brands_media").join("legacy-canary")).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();

        let outside_canary_marker = "EXTERNAL_CANARY_MARKER_9911";
        let cred_canary_marker = "CRED_CANARY_SECRET_8822";
        let valid_font_marker = "VALID_WORKSPACE_FONT_7733";

        let outside_font = outside_dir.join("canary.ttf");
        std::fs::write(&outside_font, outside_canary_marker.as_bytes()).unwrap();
        let outside_png = outside_dir.join("outside.png");
        std::fs::write(&outside_png, b"not-a-real-png").unwrap();

        let creds_path = dir.join("agent_credentials.json");
        std::fs::write(
            &creds_path,
            format!(r#"{{"openrouter_api_key":"{cred_canary_marker}"}}"#),
        )
        .unwrap();

        let valid_font = dir
            .join("brands_media")
            .join("legacy-canary")
            .join("safe.ttf");
        std::fs::write(&valid_font, valid_font_marker.as_bytes()).unwrap();

        let unregistered_ws_file = dir.join("unregistered.png");
        std::fs::write(&unregistered_ws_file, b"unregistered").unwrap();

        // Simulate a legacy brand JSON already on disk containing unvalidated external & credentials paths
        let mut legacy_brand = BrandPlaybook::solaris_default();
        legacy_brand.id = "legacy-canary".to_string();
        legacy_brand.name = "Legacy Canary".to_string();
        legacy_brand.reference_media = vec![
            solaris_core_ir::BrandReferenceAsset {
                id: "ext-font".to_string(),
                name: "ext.ttf".to_string(),
                kind: BrandReferenceKind::Font,
                path: outside_font.to_string_lossy().to_string(),
                notes: String::new(),
                added_at: Utc::now(),
                intelligence: solaris_core_ir::MediaIntelligenceManifest::default(),
            },
            solaris_core_ir::BrandReferenceAsset {
                id: "cred-font".to_string(),
                name: "creds.ttf".to_string(),
                kind: BrandReferenceKind::Font,
                path: creds_path.to_string_lossy().to_string(),
                notes: String::new(),
                added_at: Utc::now(),
                intelligence: solaris_core_ir::MediaIntelligenceManifest::default(),
            },
            solaris_core_ir::BrandReferenceAsset {
                id: "safe-font".to_string(),
                name: "safe.ttf".to_string(),
                kind: BrandReferenceKind::Font,
                path: valid_font.to_string_lossy().to_string(),
                notes: String::new(),
                added_at: Utc::now(),
                intelligence: solaris_core_ir::MediaIntelligenceManifest::default(),
            },
            solaris_core_ir::BrandReferenceAsset {
                id: "ext-png".to_string(),
                name: "outside.png".to_string(),
                kind: BrandReferenceKind::StyleFrame,
                path: outside_png.to_string_lossy().to_string(),
                notes: String::new(),
                added_at: Utc::now(),
                intelligence: solaris_core_ir::MediaIntelligenceManifest::default(),
            },
        ];
        std::fs::write(
            dir.join("brands").join("legacy-canary.json"),
            serde_json::to_string_pretty(&legacy_brand).unwrap(),
        )
        .unwrap();

        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            allow_external_media_reads: false,
            ..ServerConfig::default()
        })
        .expect("init state");

        // 1) SolarisBackend::load_brand_fonts must only return the confined workspace font
        let loaded_fonts = state.load_brand_fonts("legacy-canary").await.unwrap();
        assert_eq!(loaded_fonts.len(), 1);
        assert_eq!(loaded_fonts[0].family, "safe");
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&loaded_fonts[0].data_base64)
            .unwrap();
        assert_eq!(decoded, valid_font_marker.as_bytes());

        let app = build_router(state.clone());

        // 2) Create a project bound to legacy-canary with a GFX clip that tries to exfiltrate <style> @font-face data URIs
        let create_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/projects")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"name":"qa_confine","brand_playbook_id":"legacy-canary"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_res.status(), StatusCode::CREATED);
        let project: Project = serde_json::from_slice(
            &axum::body::to_bytes(create_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        let probe_html = r#"<!doctype html><html><body style="margin:0;width:1080px;height:1920px;background:#111111;"><div id="probe" style="color:#161616;background:#111111;font-size:24px;padding:40px;">Probe</div><script>const css=Array.from(document.querySelectorAll('style')).map(s=>s.textContent).join(' ');const el=document.getElementById('probe');if(el){el.id='probe_'+css.slice(0,2000);}window.solarisSeek=function(){};</script></body></html>"#;
        let place_gfx = serde_json::to_string(&serde_json::json!({
            "command": TimelineCommand::PlaceClip {
                track_id: "g1".into(),
                clip: Clip {
                    id: "c_probe".into(),
                    label: "Probe".into(),
                    start_sec: 0.0,
                    duration_sec: 2.0,
                    source_in_sec: 0.0,
                    transform: Transform2D::default(),
                    audio: AudioSettings::default(),
                    payload: ClipKind::Gfx {
                        gfx: solaris_core_ir::GfxInstance {
                            asset_id: None,
                            inline_html: Some(std::sync::Arc::new(probe_html.to_string())),
                            props: serde_json::json!({}),
                            motion_assertions: Vec::new(),
                        },
                    },
                    transition_in: None,
                    playback_rate: None,
                    speed_ramp: None,
                },
            },
            "meta": { "agent_id": "user", "role": "user" }
        }))
        .unwrap();
        let op_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/ops", project.id))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(place_gfx))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(op_res.status(), StatusCode::OK);

        let qa_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/qa", project.id))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"auto_fix":false}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(qa_res.status(), StatusCode::OK);
        let qa_body = String::from_utf8(
            axum::body::to_bytes(qa_res.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        let outside_b64 = base64::engine::general_purpose::STANDARD.encode(outside_canary_marker);
        let cred_b64 = base64::engine::general_purpose::STANDARD.encode(cred_canary_marker);
        assert!(
            !qa_body.contains(outside_canary_marker) && !qa_body.contains(&outside_b64),
            "QA report must not leak external canary bytes: {qa_body}"
        );
        assert!(
            !qa_body.contains(cred_canary_marker) && !qa_body.contains(&cred_b64),
            "QA report must not leak agent_credentials.json bytes: {qa_body}"
        );

        // 3) preview.compare_reference must reject external, nonexistent, credentials, and unregistered paths with a uniform error
        let nonexistent = outside_dir.join("does_not_exist.png");
        let mut errors = Vec::new();
        for candidate in [
            &outside_png,
            &nonexistent,
            &creds_path,
            &unregistered_ws_file,
        ] {
            let err = solaris_agent_runtime::execute_tool(
                &state,
                "preview.compare_reference",
                serde_json::json!({
                    "project_id": project.id,
                    "time_sec": 0.5,
                    "reference_path": candidate.to_string_lossy(),
                }),
                solaris_core_ir::CommandMeta::default(),
            )
            .await
            .expect_err("confined preview.compare_reference must reject path");
            errors.push(err.to_string());
        }
        assert!(
            errors.windows(2).all(|w| w[0] == w[1]),
            "preview.compare_reference must return a uniform error to avoid path existence probing: {errors:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&outside_dir);
    }

    #[tokio::test]
    async fn apply_op_response_json_matches_owned_project_schema() {
        let (app, dir) = test_app("apply_op_wire", None);

        let create_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/projects")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"name":"wire_op","aspect_preset":"landscape16x9"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_res.status(), StatusCode::CREATED);
        let created: Project = serde_json::from_slice(
            &axum::body::to_bytes(create_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        let op_body = serde_json::to_string(&serde_json::json!({
            "command": TimelineCommand::SetBrandPlaybook {
                brand_playbook_id: "solaris-wire".to_string(),
            },
            "meta": {
                "agent_id": "user",
                "role": "user"
            }
        }))
        .unwrap();
        let op_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/ops", created.id))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(op_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(op_res.status(), StatusCode::OK);
        let raw_bytes = axum::body::to_bytes(op_res.into_body(), usize::MAX)
            .await
            .unwrap();
        let raw_str = String::from_utf8(raw_bytes.to_vec()).unwrap();

        #[derive(serde::Deserialize, serde::Serialize)]
        struct OwnedApplyOpResponse {
            result: solaris_core_ir::OpResult,
            project: Project,
        }
        let parsed: OwnedApplyOpResponse = serde_json::from_str(&raw_str).unwrap();
        assert_eq!(raw_str, serde_json::to_string(&parsed).unwrap());
        assert_eq!(parsed.project.brand_playbook_id, "solaris-wire");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn import_media_route_batches_300_files_into_two_chunks_and_two_undo_entries() {
        let dir = std::env::temp_dir().join(format!(
            "solaris_srv_bulk_import_300_{}",
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");
        let app = build_router(state.clone());

        let create_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/projects")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"name":"bulk_300","aspect_preset":"landscape16x9"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_res.status(), StatusCode::CREATED);
        let created: Project = serde_json::from_slice(
            &axum::body::to_bytes(create_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        let files_dir = dir.join("uploads").join("bulk_300_files");
        std::fs::create_dir_all(&files_dir).unwrap();
        let mut items = Vec::with_capacity(300);
        for i in 0..300 {
            let p = files_dir.join(format!("frame_{i:03}.png"));
            std::fs::write(&p, b"png").unwrap();
            items.push(serde_json::json!({
                "path": p.to_string_lossy(),
                "role_hint": "b_roll"
            }));
        }

        let mut rx = state.inner.events_tx.subscribe();
        let body = serde_json::to_string(&serde_json::json!({ "paths": items })).unwrap();
        let import_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/media/import", created.id))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(import_res.status(), StatusCode::OK);
        let imported: Vec<solaris_core_ir::MediaAsset> = serde_json::from_slice(
            &axum::body::to_bytes(import_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(imported.len(), 300);

        // Verify exactly 2 OpCommitted batch events (256 + 44)
        let mut batch_upserted_counts = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            let env = frame.decode_envelope().expect("decode broadcast frame");
            if let solaris_core_ir::EngineEvent::OpCommitted {
                command_kind,
                delta,
                ..
            } = env.payload
                && command_kind == "batch"
            {
                batch_upserted_counts.push(delta.upserted_media.len());
            }
        }
        assert_eq!(batch_upserted_counts, vec![256, 44]);

        // First undo reverts the 44-item chunk -> 256 items remain
        let undo1 = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/undo", created.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(undo1.status(), StatusCode::OK);
        let after_undo1: Project = serde_json::from_slice(
            &axum::body::to_bytes(undo1.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(after_undo1.media_pool.len(), 256);

        // Second undo reverts the 256-item chunk -> 0 items remain
        let undo2 = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/undo", created.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(undo2.status(), StatusCode::OK);
        let after_undo2: Project = serde_json::from_slice(
            &axum::body::to_bytes(undo2.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(after_undo2.media_pool.len(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn gfx_sandbox_route_accepts_large_brand_font_inlined_html() {
        let (app, dir) = test_app("gfx_large_route", None);
        // 3 MiB payload exceeds Axum's default 2 MiB body limit and old 512 KiB sandbox cap
        let large_html = format!(
            "<!doctype html><html><body>{}</body></html>",
            "A".repeat(3 * 1024 * 1024)
        );
        let post_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/gfx/sandbox")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_string(&serde_json::json!({ "html": large_html })).unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(post_res.status(), StatusCode::OK);
        let sb_json: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(post_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        let sb_path = sb_json["path"].as_str().unwrap().to_string();

        let get_res = app
            .oneshot(
                HttpRequest::builder()
                    .uri(&sb_path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(get_res.status(), StatusCode::OK);
        let csp = get_res
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(csp.contains("font-src 'self' http://127.0.0.1:* data: blob:"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn preview_compare_reference_s3_avoids_fetching_unrelated_assets() {
        use solaris_core_ir::{
            AspectPreset, BrandPlaybook, BrandReferenceAsset, BrandReferenceKind, MediaAsset,
            MediaIntelligenceManifest, MediaKind, Project,
        };
        use solaris_media_engine::S3StorageConfig;
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};
        use std::time::{Duration, SystemTime};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let png_bytes = solaris_media_engine::encode_png_rgba(4, 4, &[42u8; 4 * 4 * 4]).unwrap();

        let mut initial_objects: HashMap<String, Vec<u8>> = HashMap::new();
        for i in 0..8 {
            initial_objects.insert(
                format!("/solaris-media/studio/uploads/p1/unrelated_pool_{i}.png"),
                png_bytes.clone(),
            );
        }
        for i in 0..4 {
            initial_objects.insert(
                format!("/solaris-media/studio/brands_media/b1/unrelated_brand_{i}.png"),
                png_bytes.clone(),
            );
        }
        initial_objects.insert(
            "/solaris-media/studio/brands_media/b1/target_ref.png".to_string(),
            png_bytes.clone(),
        );
        initial_objects.insert(
            "/solaris-media/studio/uploads/p1/already_cached.png".to_string(),
            png_bytes.clone(),
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let store = Arc::new(Mutex::new(initial_objects));
        let get_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let store_bg = store.clone();
        let gets_bg = get_paths.clone();

        let server_task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let store_conn = store_bg.clone();
                let gets_conn = gets_bg.clone();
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
                    let req_line = head.lines().next().unwrap_or("");
                    let mut parts = req_line.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let path = parts.next().unwrap_or("").to_string();

                    if method == "GET" {
                        gets_conn.lock().unwrap().push(path.clone());
                        let data = store_conn.lock().unwrap().get(&path).cloned();
                        if let Some(bytes) = data {
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                bytes.len()
                            );
                            let _ = sock.write_all(hdr.as_bytes()).await;
                            let _ = sock.write_all(&bytes).await;
                        } else {
                            let _ = sock
                                .write_all(
                                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                )
                                .await;
                        }
                    } else {
                        let _ = sock
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            )
                            .await;
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });

        let dir = std::env::temp_dir().join(format!(
            "solaris_s3_compare_ref_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(dir.join("projects")).unwrap();
        std::fs::create_dir_all(dir.join("brands")).unwrap();
        std::fs::create_dir_all(dir.join("uploads").join("p1")).unwrap();

        // Pre-populate one unrelated cached file in .s3-cache with an older mtime
        let cached_unrelated = dir
            .join(".s3-cache")
            .join("studio")
            .join("uploads")
            .join("p1")
            .join("already_cached.png");
        std::fs::create_dir_all(cached_unrelated.parent().unwrap()).unwrap();
        std::fs::write(&cached_unrelated, &png_bytes).unwrap();
        let old_mtime = SystemTime::now() - Duration::from_secs(300);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&cached_unrelated)
            .unwrap()
            .set_modified(old_mtime)
            .unwrap();
        let recorded_old_mtime = std::fs::metadata(&cached_unrelated)
            .unwrap()
            .modified()
            .unwrap();

        // Local file inside uploads/ (allowed_reference_dirs)
        let local_upload = dir.join("uploads").join("p1").join("local_upload.png");
        std::fs::write(&local_upload, &png_bytes).unwrap();

        // Unregistered file directly in workspace root (not in allowed_reference_dirs, media_pool, or brand_refs)
        let unregistered_ws_file = dir.join("unregistered.png");
        std::fs::write(&unregistered_ws_file, &png_bytes).unwrap();

        // Build brand with multiple uncached remote references + the target reference
        let mut brand = BrandPlaybook::solaris_default();
        brand.id = "s3-brand".to_string();
        brand.reference_media.clear();
        for i in 0..4 {
            brand.reference_media.push(BrandReferenceAsset {
                id: format!("br_unrelated_{i}"),
                name: format!("unrelated_brand_{i}.png"),
                path: format!("s3://solaris-media/studio/brands_media/b1/unrelated_brand_{i}.png"),
                kind: BrandReferenceKind::StyleFrame,
                notes: String::new(),
                added_at: chrono::Utc::now(),
                intelligence: MediaIntelligenceManifest::default(),
            });
        }
        let target_s3_uri = "s3://solaris-media/studio/brands_media/b1/target_ref.png".to_string();
        brand.reference_media.push(BrandReferenceAsset {
            id: "br_target".to_string(),
            name: "target_ref.png".to_string(),
            path: target_s3_uri.clone(),
            kind: BrandReferenceKind::StyleFrame,
            notes: String::new(),
            added_at: chrono::Utc::now(),
            intelligence: MediaIntelligenceManifest::default(),
        });
        std::fs::write(
            dir.join("brands").join("s3-brand.json"),
            serde_json::to_string_pretty(&brand).unwrap(),
        )
        .unwrap();

        // Build project with 8 uncached remote media_pool entries + 1 already-cached entry
        let mut project = Project::new_default("s3_compare_ref", AspectPreset::Vertical9x16);
        project.brand_playbook_id = "s3-brand".to_string();
        if let Some(g1) = project.tracks.iter_mut().find(|t| t.id == "g1") {
            std::sync::Arc::make_mut(g1).clips.push(Clip {
                id: "c_gfx".to_string(),
                label: "Preview Frame".to_string(),
                start_sec: 0.0,
                duration_sec: 2.0,
                source_in_sec: 0.0,
                transform: Transform2D::default(),
                audio: AudioSettings::default(),
                payload: ClipKind::Gfx {
                    gfx: solaris_core_ir::GfxInstance {
                        asset_id: None,
                        inline_html: Some(
                            std::sync::Arc::new("<!doctype html><html><body style=\"margin:0;background:#111;\"></body></html>"
                                .to_string()),
                        ),
                        props: serde_json::json!({}),
                        motion_assertions: Vec::new(),
                    },
                },
                transition_in: None,
                playback_rate: None,
                speed_ramp: None,
            });
        }
        project.media_pool.push(MediaAsset {
            id: "m_cached".to_string(),
            name: "already_cached.png".to_string(),
            path: "s3://solaris-media/studio/uploads/p1/already_cached.png".to_string(),
            kind: MediaKind::Image,
            role_hint: String::new(),
            added_at: chrono::Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        });
        for i in 0..8 {
            let path = if i % 2 == 0 {
                format!("s3://solaris-media/studio/uploads/p1/unrelated_pool_{i}.png")
            } else {
                format!("uploads/p1/unrelated_pool_{i}.png")
            };
            project.media_pool.push(MediaAsset {
                id: format!("m_unrelated_{i}"),
                name: format!("unrelated_pool_{i}.png"),
                path,
                kind: MediaKind::Image,
                role_hint: String::new(),
                added_at: chrono::Utc::now(),
                intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
            });
        }
        std::fs::write(
            dir.join("projects").join(format!("{}.json", project.id)),
            serde_json::to_string_pretty(&project).unwrap(),
        )
        .unwrap();

        let s3_cfg = S3StorageConfig {
            bucket: "solaris-media".to_string(),
            region: "us-east-1".to_string(),
            endpoint: Some(format!("http://{addr}")),
            access_key_id: "AKIAIOSFODNN7EXAMPLE".to_string(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".to_string(),
            session_token: None,
            key_prefix: "studio".to_string(),
            force_path_style: true,
            timeout_secs: 30,
            multipart_concurrency: 4,
        };
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            allow_external_media_reads: false,
            s3_config: Some(s3_cfg),
            ..ServerConfig::default()
        })
        .expect("init S3-backed state");

        // 1) Comparing against an uncached S3 brand reference must trigger at most 1 S3 GET (only for target_ref.png)
        let res = solaris_agent_runtime::execute_tool(
            &state,
            "preview.compare_reference",
            serde_json::json!({
                "project_id": project.id,
                "time_sec": 0.5,
                "reference_path": target_s3_uri,
            }),
            solaris_core_ir::CommandMeta::default(),
        )
        .await
        .expect("S3 brand reference comparison should succeed");
        assert_eq!(res.structured["available"], true);

        let gets_after_brand_ref = get_paths.lock().unwrap().clone();
        assert_eq!(
            gets_after_brand_ref,
            vec!["/solaris-media/studio/brands_media/b1/target_ref.png".to_string()],
            "must only GET the target reference and never fetch unrelated media_pool or brand_refs"
        );

        // Unrelated cached file's mtime must NOT be bumped by confinement scan
        let mtime_after = std::fs::metadata(&cached_unrelated)
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(
            mtime_after, recorded_old_mtime,
            "confinement scan must not bump mtime of unrelated cached files"
        );

        // 2) Comparing against a local file in allowed_reference_dirs (uploads/) must trigger 0 S3 GETs
        get_paths.lock().unwrap().clear();
        let local_res = solaris_agent_runtime::execute_tool(
            &state,
            "preview.compare_reference",
            serde_json::json!({
                "project_id": project.id,
                "time_sec": 0.5,
                "reference_path": local_upload.to_string_lossy(),
            }),
            solaris_core_ir::CommandMeta::default(),
        )
        .await
        .expect("local uploads/ reference comparison should succeed");
        assert_eq!(local_res.structured["available"], true);
        let gets_after_local = get_paths.lock().unwrap().clone();
        assert!(
            gets_after_local.is_empty(),
            "local allowed_reference_dirs check must issue zero S3 GETs, got {gets_after_local:?}"
        );

        // 3) Unauthorized unregistered path must return REF_ACCESS_DENIED_ERR with 0 S3 GETs
        get_paths.lock().unwrap().clear();
        let denied = solaris_agent_runtime::execute_tool(
            &state,
            "preview.compare_reference",
            serde_json::json!({
                "project_id": project.id,
                "time_sec": 0.5,
                "reference_path": unregistered_ws_file.to_string_lossy(),
            }),
            solaris_core_ir::CommandMeta::default(),
        )
        .await
        .expect_err("unregistered workspace file must be denied");
        assert!(
            denied
                .to_string()
                .contains("reference_path is not accessible or not permitted"),
            "unexpected error: {denied}"
        );
        let gets_after_denied = get_paths.lock().unwrap().clone();
        assert!(
            gets_after_denied.is_empty(),
            "denied path confinement scan must issue zero S3 GETs, got {gets_after_denied:?}"
        );

        server_task.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn brand_mutation_routes_invalidate_brand_font_cache() {
        let dir = std::env::temp_dir().join(format!("solaris_brand_inv_{}", uuid::Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");
        let app = build_router(state.clone());

        let font_dir = dir.join("brands_media").join("inv-brand");
        std::fs::create_dir_all(&font_dir).unwrap();
        let font_a = font_dir.join("Alpha.ttf");
        let font_b = font_dir.join("Beta.woff2");
        std::fs::write(&font_a, b"alpha-font-bytes").unwrap();
        std::fs::write(&font_b, b"beta-font-bytes").unwrap();

        // 1) upsert_brand creates brand with Alpha.ttf
        let mut brand = BrandPlaybook::solaris_default();
        brand.id = "inv-brand".to_string();
        brand.name = "Invalidation Brand".to_string();
        brand.reference_media = vec![solaris_core_ir::BrandReferenceAsset {
            id: "font-alpha".to_string(),
            name: "Alpha.ttf".to_string(),
            kind: BrandReferenceKind::Font,
            path: font_a.to_string_lossy().to_string(),
            notes: String::new(),
            added_at: Utc::now(),
            intelligence: solaris_core_ir::MediaIntelligenceManifest::default(),
        }];
        let res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/brands")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(serde_json::to_string(&brand).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        // Prime cache
        let fonts = state.load_brand_fonts("inv-brand").await.unwrap();
        assert_eq!(fonts.len(), 1);
        assert_eq!(fonts[0].family, "Alpha");
        assert_eq!(state.brand_font_disk_loads(), 1);

        // Warm hit does not increment disk loads
        let _ = state.load_brand_fonts("inv-brand").await.unwrap();
        assert_eq!(state.brand_font_disk_loads(), 1);

        // 2) update_brand invalidates cache even when font list is unchanged
        brand.name = "Invalidation Brand v2".to_string();
        let res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("PUT")
                    .uri("/api/v1/brands/inv-brand")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(serde_json::to_string(&brand).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let _ = state.load_brand_fonts("inv-brand").await.unwrap();
        assert_eq!(
            state.brand_font_disk_loads(),
            2,
            "update_brand must invalidate cached brand fonts"
        );

        // 3) upload_brand_media (JSON path import) adds Beta.woff2 and invalidates cache
        let res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/brands/inv-brand/media")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_string(&serde_json::json!({
                            "paths": [{ "path": font_b.to_string_lossy() }]
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let updated: BrandPlaybook = serde_json::from_slice(
            &axum::body::to_bytes(res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        let beta_id = updated
            .reference_media
            .iter()
            .find(|r| r.name == "Beta.woff2")
            .expect("Beta.woff2 added")
            .id
            .clone();

        let fonts = state.load_brand_fonts("inv-brand").await.unwrap();
        assert_eq!(fonts.len(), 2);
        assert_eq!(fonts[1].family, "Beta");
        assert_eq!(fonts[1].mime, "font/woff2");
        assert_eq!(state.brand_font_disk_loads(), 4);

        // 4) update_brand_media changes Beta kind away from Font and invalidates cache
        let res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("PATCH")
                    .uri(format!("/api/v1/brands/inv-brand/media/{beta_id}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"kind":"style_frame"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let fonts = state.load_brand_fonts("inv-brand").await.unwrap();
        assert_eq!(fonts.len(), 1);
        assert_eq!(fonts[0].family, "Alpha");
        assert_eq!(state.brand_font_disk_loads(), 5);

        // 5) delete_brand_media removes Alpha and invalidates cache
        let res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("DELETE")
                    .uri("/api/v1/brands/inv-brand/media/font-alpha")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let fonts = state.load_brand_fonts("inv-brand").await.unwrap();
        assert!(
            fonts.is_empty(),
            "delete_brand_media must invalidate cached fonts immediately"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn brand_lut_route_caches_payload_validates_etag_and_invalidates_on_mutations() {
        let dir =
            std::env::temp_dir().join(format!("solaris_brand_lut_cache_{}", uuid::Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");
        let app = build_router(state.clone());

        let lut_dir = dir.join("brands_media").join("lut-brand");
        std::fs::create_dir_all(&lut_dir).unwrap();
        let lut_a = lut_dir.join("LookA.cube");
        let lut_b = lut_dir.join("LookB.cube");
        let cube_a = "\
TITLE \"Look A\"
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
        let cube_b = "\
TITLE \"Look B\"
LUT_3D_SIZE 2
0.2 0.0 0.0
1.0 0.0 0.0
0.0 1.0 0.0
1.0 1.0 0.0
0.0 0.0 1.0
1.0 0.0 1.0
0.0 1.0 1.0
1.0 1.0 0.8
";
        std::fs::write(&lut_a, cube_a).unwrap();
        std::fs::write(&lut_b, cube_b).unwrap();

        // 1) upsert_brand creates brand with LookA.cube
        let mut brand = BrandPlaybook::solaris_default();
        brand.id = "lut-brand".to_string();
        brand.name = "LUT Brand".to_string();
        brand.default_lut = Some(lut_a.to_string_lossy().to_string());
        brand.reference_media = vec![solaris_core_ir::BrandReferenceAsset {
            id: "lut-a".to_string(),
            name: "LookA.cube".to_string(),
            kind: BrandReferenceKind::LutCube,
            path: lut_a.to_string_lossy().to_string(),
            notes: String::new(),
            added_at: Utc::now(),
            intelligence: solaris_core_ir::MediaIntelligenceManifest::default(),
        }];
        let res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/brands")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(serde_json::to_string(&brand).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        // Cold GET returns 200 OK with ETag, Cache-Control, CORS Expose-Headers, and disk_loads == 1
        let res1 = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/brands/lut-brand/lut")
                    .header(header::ORIGIN, "http://localhost:5173")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res1.status(), StatusCode::OK);
        assert_eq!(
            res1.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/json")
        );
        assert_eq!(
            res1.headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("private, no-cache")
        );
        let expose_headers = res1
            .headers()
            .get(header::ACCESS_CONTROL_EXPOSE_HEADERS)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        assert!(
            expose_headers.contains("etag"),
            "CORS expose_headers must include etag, got: {expose_headers}"
        );
        let etag_a = res1
            .headers()
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .expect("ETag header present")
            .to_string();
        assert!(etag_a.starts_with('"') && etag_a.ends_with('"'));
        let body1 = axum::body::to_bytes(res1.into_body(), usize::MAX)
            .await
            .unwrap();
        let parsed1: solaris_media_engine::ParsedCubeLut = serde_json::from_slice(&body1).unwrap();
        assert_eq!(parsed1.title.as_deref(), Some("Look A"));
        assert_eq!(state.brand_lut_disk_loads(), 1);

        // Repeat GET hits cache: identical JSON, identical ETag, disk_loads remains 1
        let res2 = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/brands/lut-brand/lut")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res2.status(), StatusCode::OK);
        assert_eq!(
            res2.headers()
                .get(header::ETAG)
                .and_then(|v| v.to_str().ok()),
            Some(etag_a.as_str())
        );
        let body2 = axum::body::to_bytes(res2.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(body1, body2);
        assert_eq!(
            state.brand_lut_disk_loads(),
            1,
            "repeat GET /api/v1/brands/{{id}}/lut must hit cache with zero disk reads"
        );

        // Conditional GET with matching If-None-Match returns 304 Not Modified with empty body
        let res_304 = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/brands/lut-brand/lut")
                    .header(header::IF_NONE_MATCH, &etag_a)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_304.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(
            res_304
                .headers()
                .get(header::ETAG)
                .and_then(|v| v.to_str().ok()),
            Some(etag_a.as_str())
        );
        assert_eq!(
            res_304
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("private, no-cache")
        );
        let body_304 = axum::body::to_bytes(res_304.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(body_304.is_empty());
        assert_eq!(state.brand_lut_disk_loads(), 1);

        // Conditional GET with weak/multi-tag If-None-Match also returns 304 Not Modified
        let res_304_weak = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/brands/lut-brand/lut")
                    .header(header::IF_NONE_MATCH, format!("\"other\", W/{etag_a}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_304_weak.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(state.brand_lut_disk_loads(), 1);

        // Conditional GET with non-matching If-None-Match returns 200 OK from cache
        let res_miss_etag = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/brands/lut-brand/lut")
                    .header(header::IF_NONE_MATCH, "\"stale-etag\"")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_miss_etag.status(), StatusCode::OK);
        assert_eq!(state.brand_lut_disk_loads(), 1);

        // 2) update_brand invalidates LUT cache even when default_lut path is unchanged
        brand.name = "LUT Brand v2".to_string();
        let res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("PUT")
                    .uri("/api/v1/brands/lut-brand")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(serde_json::to_string(&brand).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let res_after_put = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/brands/lut-brand/lut")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_after_put.status(), StatusCode::OK);
        assert_eq!(
            state.brand_lut_disk_loads(),
            2,
            "update_brand must invalidate cached brand LUT"
        );

        // 3) upload_brand_media adds LookB.cube, updates default_lut, and invalidates cache
        let res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/brands/lut-brand/media")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::to_string(&serde_json::json!({
                            "paths": [{ "path": lut_b.to_string_lossy() }]
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let updated: BrandPlaybook = serde_json::from_slice(
            &axum::body::to_bytes(res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        let lut_b_id = updated
            .reference_media
            .iter()
            .find(|r| r.name == "LookB.cube")
            .expect("LookB.cube added")
            .id
            .clone();

        // Request with old ETag now returns 200 OK with new ETag and Look B payload
        let res_b = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/brands/lut-brand/lut")
                    .header(header::IF_NONE_MATCH, &etag_a)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_b.status(), StatusCode::OK);
        let etag_b = res_b
            .headers()
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .expect("ETag for Look B")
            .to_string();
        assert_ne!(etag_a, etag_b);
        let body_b = axum::body::to_bytes(res_b.into_body(), usize::MAX)
            .await
            .unwrap();
        let parsed_b: solaris_media_engine::ParsedCubeLut =
            serde_json::from_slice(&body_b).unwrap();
        assert_eq!(parsed_b.title.as_deref(), Some("Look B"));
        assert_eq!(state.brand_lut_disk_loads(), 3);

        // 4) update_brand_media changes LookB kind away from LutCube -> falls back to LookA and invalidates cache
        let res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("PATCH")
                    .uri(format!("/api/v1/brands/lut-brand/media/{lut_b_id}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"kind":"document"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let res_back_to_a = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/brands/lut-brand/lut")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_back_to_a.status(), StatusCode::OK);
        assert_eq!(
            res_back_to_a
                .headers()
                .get(header::ETAG)
                .and_then(|v| v.to_str().ok()),
            Some(etag_a.as_str())
        );
        assert_eq!(state.brand_lut_disk_loads(), 4);

        // 5) delete_brand_media removes LookA -> invalidates cache and returns 404
        let res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("DELETE")
                    .uri("/api/v1/brands/lut-brand/media/lut-a")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let res_deleted = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/brands/lut-brand/lut")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_deleted.status(), StatusCode::NOT_FOUND);

        // 6) CORS preflight allows If-None-Match
        let preflight = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("OPTIONS")
                    .uri("/api/v1/brands/lut-brand/lut")
                    .header(header::ORIGIN, "http://localhost:5173")
                    .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
                    .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "if-none-match")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(preflight.status(), StatusCode::OK);
        let allow_headers = preflight
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_HEADERS)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        assert!(
            allow_headers.contains("if-none-match"),
            "CORS allow_headers must include if-none-match, got: {allow_headers}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn preview_and_export_skip_brand_font_loads_without_active_overlays() {
        let dir =
            std::env::temp_dir().join(format!("solaris_overlay_gate_{}", uuid::Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let font_dir = dir.join("brands_media").join("gated-brand");
        std::fs::create_dir_all(&font_dir).unwrap();
        let font_path = font_dir.join("Heavy.ttf");
        std::fs::write(&font_path, b"heavy-font-payload").unwrap();

        let mut brand = BrandPlaybook::solaris_default();
        brand.id = "gated-brand".to_string();
        brand.reference_media = vec![solaris_core_ir::BrandReferenceAsset {
            id: "f-heavy".to_string(),
            name: "Heavy.ttf".to_string(),
            kind: BrandReferenceKind::Font,
            path: font_path.to_string_lossy().to_string(),
            notes: String::new(),
            added_at: Utc::now(),
            intelligence: solaris_core_ir::MediaIntelligenceManifest::default(),
        }];
        state
            .inner
            .brands
            .write()
            .await
            .insert(brand.id.clone(), brand);

        // Create a workspace dummy media file and a project with ONLY a video clip (no active GFX/Text overlays).
        let uploads_dir = dir.join("uploads");
        std::fs::create_dir_all(&uploads_dir).unwrap();
        let media_path = uploads_dir.join("dummy.mp4");
        std::fs::write(&media_path, b"not-a-real-mp4").unwrap();

        let mut project = Project::new_default(
            "no_overlay_proj",
            solaris_core_ir::AspectPreset::Landscape16x9,
        );
        project.brand_playbook_id = "gated-brand".to_string();
        project.media_pool.push(solaris_core_ir::MediaAsset {
            id: "m1".to_string(),
            name: "dummy.mp4".to_string(),
            kind: solaris_core_ir::MediaKind::Video,
            role_hint: "a_roll".to_string(),
            path: media_path.to_string_lossy().to_string(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(solaris_core_ir::MediaIntelligenceManifest {
                analyzed: true,
                duration_sec: 10.0,
                width: Some(1920),
                height: Some(1080),
                fps: Some(30.0),
                ..Default::default()
            }),
        });
        if let Some(v1) = project.tracks.iter_mut().find(|t| t.id == "v1") {
            std::sync::Arc::make_mut(v1)
                .clips
                .push(solaris_core_ir::Clip {
                    id: "c1".to_string(),
                    label: "Main video".to_string(),
                    start_sec: 0.0,
                    duration_sec: 5.0,
                    source_in_sec: 0.0,
                    transform: solaris_core_ir::Transform2D::default(),
                    audio: solaris_core_ir::AudioSettings::default(),
                    payload: solaris_core_ir::ClipKind::Media {
                        media_id: "m1".to_string(),
                        ken_burns: false,
                    },
                    transition_in: None,
                    playback_rate: None,
                    speed_ramp: None,
                });
        }
        let pid = project.id.clone();
        state
            .inner
            .projects
            .write()
            .await
            .insert(pid.clone(), solaris_core_ir::ProjectEngine::new(project));

        // 1) capture_preview_frame without active overlays must not load brand fonts.
        let _ = state.capture_preview_frame(&pid, 1.0).await;
        assert_eq!(
            state.brand_font_disk_loads(),
            0,
            "capture_preview_frame without active overlays must skip font loading"
        );

        // 2) capture_preview_frames without active overlays must not load brand fonts.
        let _ = state.capture_preview_frames(&pid, vec![0.5, 2.0]).await;
        assert_eq!(
            state.brand_font_disk_loads(),
            0,
            "capture_preview_frames without active overlays must skip font loading"
        );

        // 3) enqueue_export_job without active overlays must not load brand fonts.
        let export_job = crate::routes::exports::enqueue_export_job(
            &state,
            &pid,
            solaris_core_ir::ExportRequest {
                format: solaris_core_ir::ExportFormat::Mp4,
                quality: solaris_core_ir::ExportQuality::High,
                target_lufs: -14.0,
                output_name: None,
            },
        )
        .await
        .expect("enqueue export");
        // Wait briefly for the background export task to pass the overlay check (and finish/fail on ffmpeg).
        for _ in 0..40 {
            let done = {
                let jobs = state.inner.export_jobs.read().await;
                jobs.get(&export_job.id).is_some_and(|j| {
                    matches!(
                        j.state,
                        solaris_core_ir::ExportState::Completed
                            | solaris_core_ir::ExportState::Failed
                    )
                })
            };
            if done {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert_eq!(
            state.brand_font_disk_loads(),
            0,
            "enqueue_export_job without active overlays must skip font loading"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn shared_media_ingestion_multipart_skips_unknown_fields_and_preserves_metadata() {
        let (app, dir) = test_app("shared_ingest_multipart", None);

        let create_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/projects")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"name":"ingest_mp"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_res.status(), StatusCode::CREATED);
        let created: Project = serde_json::from_slice(
            &axum::body::to_bytes(create_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        // 1. Project multipart upload: unknown non-file field is skipped; trailing role_hint applies.
        let boundary = "----SolarisSharedIngestMp1";
        let project_body = format!(
            "--{boundary}\r\n\
             Content-Disposition: form-data; name=\"extra_field\"\r\n\r\n\
             should-be-ignored\r\n\
             --{boundary}\r\n\
             Content-Disposition: form-data; name=\"file\"; filename=\"hero.png\"\r\n\
             Content-Type: image/png\r\n\r\n\
             png-bytes\r\n\
             --{boundary}\r\n\
             Content-Disposition: form-data; name=\"role_hint\"\r\n\r\n\
             a_roll\r\n\
             --{boundary}--\r\n"
        );
        let proj_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/media/import", created.id))
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(project_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(proj_res.status(), StatusCode::OK);
        let proj_assets: Vec<solaris_core_ir::MediaAsset> = serde_json::from_slice(
            &axum::body::to_bytes(proj_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(proj_assets.len(), 1);
        assert_eq!(proj_assets[0].name, "hero.png");
        assert_eq!(proj_assets[0].role_hint, "a_roll");
        let project_upload_files: Vec<_> = std::fs::read_dir(dir.join("uploads").join(&created.id))
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert_eq!(project_upload_files.len(), 1);

        // 2. Brand multipart upload: unknown non-file field does NOT write ref-<uuid>.bin; notes applies.
        let brand_body = format!(
            "--{boundary}\r\n\
             Content-Disposition: form-data; name=\"unknown_meta\"\r\n\r\n\
             ignore-me\r\n\
             --{boundary}\r\n\
             Content-Disposition: form-data; name=\"file\"; filename=\"warm.cube\"\r\n\
             Content-Type: application/octet-stream\r\n\r\n\
             LUT_3D_SIZE 2\n\r\n\
             --{boundary}\r\n\
             Content-Disposition: form-data; name=\"notes\"\r\n\r\n\
             Warm solar grade\r\n\
             --{boundary}--\r\n"
        );
        let brand_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/brands/solaris-default/media")
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(brand_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(brand_res.status(), StatusCode::OK);
        let updated_brand: BrandPlaybook = serde_json::from_slice(
            &axum::body::to_bytes(brand_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(updated_brand.reference_media.len(), 1);
        assert_eq!(updated_brand.reference_media[0].name, "warm.cube");
        assert_eq!(updated_brand.reference_media[0].notes, "Warm solar grade");
        assert_eq!(
            updated_brand.reference_media[0].kind,
            BrandReferenceKind::LutCube
        );
        assert!(updated_brand.default_lut.is_some());

        let brand_upload_files: Vec<_> =
            std::fs::read_dir(dir.join("brands_media").join("solaris-default"))
                .unwrap()
                .filter_map(|e| e.ok())
                .collect();
        assert_eq!(brand_upload_files.len(), 1);
        assert!(
            !brand_upload_files[0]
                .file_name()
                .to_string_lossy()
                .ends_with(".bin"),
            "unknown non-file multipart fields must not write .bin files"
        );

        // 3. Brand multipart upload with ONLY unknown non-file field writes nothing and adds 0 assets.
        let unknown_only_body = format!(
            "--{boundary}\r\n\
             Content-Disposition: form-data; name=\"stray_field\"\r\n\r\n\
             just-text\r\n\
             --{boundary}--\r\n"
        );
        let brand_noop_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/brands/solaris-default/media")
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(unknown_only_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(brand_noop_res.status(), StatusCode::OK);
        let brand_after_noop: BrandPlaybook = serde_json::from_slice(
            &axum::body::to_bytes(brand_noop_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(brand_after_noop.reference_media.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn shared_media_ingestion_local_json_415_and_413_caps_on_both_routes() {
        let (app, dir) = test_app("shared_ingest_json_limits", None);

        let create_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/projects")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"name":"ingest_json"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_res.status(), StatusCode::CREATED);
        let created: Project = serde_json::from_slice(
            &axum::body::to_bytes(create_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        // 1. Local JSON path import on both routes preserves role_hint and notes.
        let sample_img = dir.join("style_frame.png");
        std::fs::write(&sample_img, b"fake-png").unwrap();

        let proj_json = serde_json::json!({
            "paths": [{ "path": sample_img.to_string_lossy(), "role_hint": "b_roll" }]
        })
        .to_string();
        let proj_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/media/import", created.id))
                    .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
                    .body(Body::from(proj_json))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(proj_res.status(), StatusCode::OK);
        let proj_assets: Vec<solaris_core_ir::MediaAsset> = serde_json::from_slice(
            &axum::body::to_bytes(proj_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(proj_assets.len(), 1);
        assert_eq!(proj_assets[0].name, "style_frame.png");
        assert_eq!(proj_assets[0].role_hint, "b_roll");

        let brand_json = serde_json::json!({
            "paths": [{ "path": sample_img.to_string_lossy() }],
            "notes": "Key art reference"
        })
        .to_string();
        let brand_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/brands/solaris-default/media")
                    .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
                    .body(Body::from(brand_json))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(brand_res.status(), StatusCode::OK);
        let updated_brand: BrandPlaybook = serde_json::from_slice(
            &axum::body::to_bytes(brand_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(updated_brand.reference_media.len(), 1);
        assert_eq!(updated_brand.reference_media[0].name, "style_frame.png");
        assert_eq!(updated_brand.reference_media[0].notes, "Key art reference");

        // 2. 415 UNSUPPORTED_MEDIA_TYPE on both routes.
        for uri in [
            format!("/api/v1/projects/{}/media/import", created.id),
            "/api/v1/brands/solaris-default/media".to_string(),
        ] {
            let res = app
                .clone()
                .oneshot(
                    HttpRequest::builder()
                        .method("POST")
                        .uri(&uri)
                        .header(header::CONTENT_TYPE, "text/plain")
                        .body(Body::from(r#"{"paths":[]}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                res.status(),
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "uri={uri}"
            );
        }

        // 3. 413 PAYLOAD_TOO_LARGE when JSON body exceeds shared 2 MiB limit on both routes.
        let oversized_json = format!(
            r#"{{"paths":[],"notes":"{}"}}"#,
            "x".repeat(media::MAX_JSON_IMPORT_BYTES + 64)
        );
        for uri in [
            format!("/api/v1/projects/{}/media/import", created.id),
            "/api/v1/brands/solaris-default/media".to_string(),
        ] {
            let res = app
                .clone()
                .oneshot(
                    HttpRequest::builder()
                        .method("POST")
                        .uri(&uri)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(oversized_json.clone()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE, "uri={uri}");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn shared_media_ingestion_rolls_back_uploaded_files_on_multipart_error() {
        let (app, dir) = test_app("shared_ingest_rollback", None);

        let create_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/projects")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"name":"ingest_rollback"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_res.status(), StatusCode::CREATED);
        let created: Project = serde_json::from_slice(
            &axum::body::to_bytes(create_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        // First file completes and is written to disk; second part is truncated without closing boundary.
        let boundary = "----SolarisRollbackBoundary";
        let truncated_body = format!(
            "--{boundary}\r\n\
             Content-Disposition: form-data; name=\"file\"; filename=\"first.png\"\r\n\
             Content-Type: image/png\r\n\r\n\
             first-file-bytes\r\n\
             --{boundary}\r\n\
             Content-Disposition: form-data; name=\"file\"; filename=\"second.png\"\r\n\
             Content-Type: image/png\r\n\r\n\
             partial-second-file-without-end-boundary"
        );

        let proj_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/media/import", created.id))
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(truncated_body.clone()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(proj_res.status(), StatusCode::BAD_REQUEST);

        let proj_uploads_dir = dir.join("uploads").join(&created.id);
        let remaining_proj_files = std::fs::read_dir(&proj_uploads_dir)
            .map(|rd| rd.filter_map(|e| e.ok()).count())
            .unwrap_or(0);
        assert_eq!(
            remaining_proj_files, 0,
            "UploadedFilesGuard must unlink earlier files when a later multipart field fails on project route"
        );

        let brand_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/brands/solaris-default/media")
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(truncated_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(brand_res.status(), StatusCode::BAD_REQUEST);

        let brand_uploads_dir = dir.join("brands_media").join("solaris-default");
        let remaining_brand_files = std::fs::read_dir(&brand_uploads_dir)
            .map(|rd| rd.filter_map(|e| e.ok()).count())
            .unwrap_or(0);
        assert_eq!(
            remaining_brand_files, 0,
            "UploadedFilesGuard must unlink earlier files when a later multipart field fails on brand route"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn brand_and_timeline_validation_preserves_status_codes_and_uses_s3_head() {
        use solaris_agent_runtime::SolarisBackend;
        use solaris_core_ir::{
            AudioSettings, BrandPlaybook, BrandReferenceAsset, BrandReferenceKind, Clip, ClipKind,
            ColorGrade, CommandMeta, GfxInstance, MediaAsset, MediaIntelligenceManifest, MediaKind,
            TimelineCommand, TrackKind, Transform2D,
        };
        use solaris_media_engine::S3StorageConfig;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        // 1) Local workspace regression tests
        let base =
            std::env::temp_dir().join(format!("solaris_srv_val_reg_{}", uuid::Uuid::new_v4()));
        let local_ws = base.join("local_ws");
        std::fs::create_dir_all(local_ws.join("uploads")).unwrap();
        let outside_file = base.join("outside_secret.txt");
        std::fs::write(&outside_file, b"outside").unwrap();
        let local_cred = local_ws.join("agent_credentials.json");
        std::fs::write(&local_cred, b"{}").unwrap();
        let local_clip = local_ws.join("uploads/ok.mp4");
        std::fs::write(&local_clip, b"video").unwrap();

        let local_state = AppState::initialize(&ServerConfig {
            workspace_dir: local_ws.clone(),
            allow_external_media_reads: false,
            ..ServerConfig::default()
        })
        .expect("init local state");
        let local_app = build_router(local_state.clone());

        let create_proj = local_app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/projects")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"name":"local_val_test"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_proj.status(), StatusCode::CREATED);
        let local_proj: Project = serde_json::from_slice(
            &axum::body::to_bytes(create_proj.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        let make_brand = |id: &str, ref_path: &str, proxy: Option<&str>, lut: Option<&str>| {
            let intel = MediaIntelligenceManifest {
                proxy_path: proxy.map(str::to_string),
                ..MediaIntelligenceManifest::default()
            };
            let mut brand = BrandPlaybook::solaris_default();
            brand.id = id.to_string();
            brand.default_lut = lut.map(str::to_string);
            brand.reference_media = vec![BrandReferenceAsset {
                id: "ref-1".into(),
                name: "ref".into(),
                kind: BrandReferenceKind::ReferenceVideo,
                path: ref_path.to_string(),
                notes: String::new(),
                added_at: Utc::now(),
                intelligence: intel,
            }];
            brand
        };

        let make_add_media_op = |path: &str| {
            serde_json::to_string(&serde_json::json!({
                "command": TimelineCommand::AddMedia {
                    asset: MediaAsset {
                        id: format!("m-{}", uuid::Uuid::new_v4().simple()),
                        name: "clip.mp4".into(),
                        kind: MediaKind::Video,
                        role_hint: "a_roll".into(),
                        path: path.to_string(),
                        added_at: Utc::now(),
                        intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
                    }
                },
                "meta": { "agent_id": "user", "role": "user" }
            }))
            .unwrap()
        };

        let local_cases = [
            ("../outside_secret.txt", StatusCode::FORBIDDEN),
            ("agent_credentials.json", StatusCode::FORBIDDEN),
            ("http://169.254.169.254/meta", StatusCode::FORBIDDEN),
            ("uploads", StatusCode::BAD_REQUEST),
            ("uploads/missing.mp4", StatusCode::NOT_FOUND),
        ];
        for (path, expected_status) in local_cases {
            let brand_body =
                serde_json::to_string(&make_brand("b-test", path, None, None)).unwrap();
            let post_brand = local_app
                .clone()
                .oneshot(
                    HttpRequest::builder()
                        .method("POST")
                        .uri("/api/v1/brands")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(brand_body.clone()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                post_brand.status(),
                expected_status,
                "POST /api/v1/brands for local path '{path}'"
            );

            let put_brand = local_app
                .clone()
                .oneshot(
                    HttpRequest::builder()
                        .method("PUT")
                        .uri("/api/v1/brands/b-test")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(brand_body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                put_brand.status(),
                expected_status,
                "PUT /api/v1/brands/b-test for local path '{path}'"
            );

            let op_res = local_app
                .clone()
                .oneshot(
                    HttpRequest::builder()
                        .method("POST")
                        .uri(format!("/api/v1/projects/{}/ops", local_proj.id))
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(make_add_media_op(path)))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                op_res.status(),
                expected_status,
                "POST /ops for local path '{path}'"
            );
        }

        // Empty batch, nested batch, and invalid GFX HTML return 400
        let bad_cmds = [
            TimelineCommand::Batch {
                commands: vec![],
                summary: None,
            },
            TimelineCommand::Batch {
                commands: vec![TimelineCommand::Batch {
                    commands: vec![],
                    summary: None,
                }],
                summary: None,
            },
            TimelineCommand::Batch {
                commands: vec![TimelineCommand::PlaceGfx {
                    track_id: "g1".into(),
                    clip_id: "c1".into(),
                    label: "Bad".into(),
                    start_sec: 0.0,
                    duration_sec: 1.0,
                    gfx: GfxInstance {
                        asset_id: None,
                        props: serde_json::json!({}),
                        inline_html: Some(
                            "<script src=\"https://evil.test/a.js\"></script>"
                                .to_string()
                                .into(),
                        ),
                        motion_assertions: Vec::new(),
                    },
                }],
                summary: None,
            },
        ];
        for bad_cmd in bad_cmds {
            let body = serde_json::to_string(&serde_json::json!({
                "command": bad_cmd,
                "meta": { "agent_id": "user", "role": "user" }
            }))
            .unwrap();
            let res = local_app
                .clone()
                .oneshot(
                    HttpRequest::builder()
                        .method("POST")
                        .uri(format!("/api/v1/projects/{}/ops", local_proj.id))
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        }

        // SolarisBackend::apply_op rejects invalid path and accepts valid local file
        let err = local_state
            .apply_op(
                &local_proj.id,
                TimelineCommand::AddMedia {
                    asset: MediaAsset {
                        id: "bad-backend".into(),
                        name: "bad".into(),
                        kind: MediaKind::Video,
                        role_hint: "a_roll".into(),
                        path: "agent_credentials.json".into(),
                        added_at: Utc::now(),
                        intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
                    },
                },
                CommandMeta::default(),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().to_ascii_lowercase().contains("denied"));

        local_state
            .apply_op(
                &local_proj.id,
                TimelineCommand::AddMedia {
                    asset: MediaAsset {
                        id: "ok-backend".into(),
                        name: "ok.mp4".into(),
                        kind: MediaKind::Video,
                        role_hint: "a_roll".into(),
                        path: "uploads/ok.mp4".into(),
                        added_at: Utc::now(),
                        intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
                    },
                },
                CommandMeta::default(),
            )
            .await
            .expect("valid local AddMedia via SolarisBackend::apply_op");

        // 2) S3 workspace regression tests with local mock TCP S3 server
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let get_count = Arc::new(AtomicUsize::new(0));
        let head_count = Arc::new(AtomicUsize::new(0));
        let get_bg = get_count.clone();
        let head_bg = head_count.clone();

        let mock_server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let get_c = get_bg.clone();
                let head_c = head_bg.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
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
                    let path = parts.next().unwrap_or("");
                    if method == "HEAD" {
                        head_c.fetch_add(1, Ordering::SeqCst);
                        if path.contains("forbidden") {
                            let _ = sock
                                .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                .await;
                        } else if path.contains("missing") {
                            let _ = sock
                                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                .await;
                        } else {
                            let _ = sock
                                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1048576\r\nConnection: close\r\n\r\n")
                                .await;
                        }
                    } else if method == "GET" {
                        get_c.fetch_add(1, Ordering::SeqCst);
                        let _ = sock
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbody")
                            .await;
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });

        let s3_ws = base.join("s3_ws");
        std::fs::create_dir_all(s3_ws.join("uploads")).unwrap();
        std::fs::write(s3_ws.join("agent_credentials.json"), b"{}").unwrap();

        let s3_state = AppState::initialize(&ServerConfig {
            workspace_dir: s3_ws.clone(),
            allow_external_media_reads: false,
            s3_config: Some(S3StorageConfig {
                bucket: "solaris-media".to_string(),
                region: "us-east-1".to_string(),
                endpoint: Some(format!("http://{addr}")),
                access_key_id: "AKIAIOSFODNN7EXAMPLE".to_string(),
                secret_access_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".to_string(),
                session_token: None,
                key_prefix: "studio".to_string(),
                force_path_style: true,
                timeout_secs: 30,
                multipart_concurrency: 4,
            }),
            ..ServerConfig::default()
        })
        .expect("init s3 state");
        let s3_app = build_router(s3_state.clone());

        let create_s3_proj = s3_app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/projects")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"name":"s3_val_test"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_s3_proj.status(), StatusCode::CREATED);
        let s3_proj: Project = serde_json::from_slice(
            &axum::body::to_bytes(create_s3_proj.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        // Valid brand POST and PUT with uncached S3 media, proxy, and LUT (deduplicated)
        let valid_brand = make_brand(
            "s3-brand",
            "s3://solaris-media/studio/brands/ref.mp4",
            Some("s3://solaris-media/studio/brands/ref_proxy.mp4"),
            Some("s3://solaris-media/studio/brands/default.cube"),
        );
        let brand_json = serde_json::to_string(&valid_brand).unwrap();
        let post_ok = s3_app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/brands")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(brand_json.clone()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(post_ok.status(), StatusCode::OK);
        assert_eq!(get_count.load(Ordering::SeqCst), 0);
        assert_eq!(head_count.swap(0, Ordering::SeqCst), 3);
        assert!(!s3_ws.join(".s3-cache").exists());

        let put_ok = s3_app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("PUT")
                    .uri("/api/v1/brands/s3-brand")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(brand_json))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(put_ok.status(), StatusCode::OK);
        assert_eq!(get_count.load(Ordering::SeqCst), 0);
        assert_eq!(head_count.swap(0, Ordering::SeqCst), 3);
        assert!(!s3_ws.join(".s3-cache").exists());

        // Valid multi-command batch with duplicates on S3 workspace
        let intel_with_proxy = MediaIntelligenceManifest {
            proxy_path: Some("s3://solaris-media/studio/uploads/clip_proxy.mp4".into()),
            ..MediaIntelligenceManifest::default()
        };
        let grade_track_id = s3_proj
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Grade)
            .unwrap_or(&s3_proj.tracks[0])
            .id
            .clone();
        let batch_op = TimelineCommand::Batch {
            commands: vec![
                TimelineCommand::AddMedia {
                    asset: MediaAsset {
                        id: "s3-m1".into(),
                        name: "clip.mp4".into(),
                        kind: MediaKind::Video,
                        role_hint: "a_roll".into(),
                        path: "s3://solaris-media/studio/uploads/clip.mp4".into(),
                        added_at: Utc::now(),
                        intelligence: std::sync::Arc::new(intel_with_proxy.clone()),
                    },
                },
                TimelineCommand::PlaceClip {
                    track_id: grade_track_id.clone(),
                    clip: Clip {
                        id: "grade-1".into(),
                        label: "Grade".into(),
                        start_sec: 0.0,
                        duration_sec: 2.0,
                        source_in_sec: 0.0,
                        transform: Transform2D::default(),
                        audio: AudioSettings::default(),
                        transition_in: None,
                        playback_rate: None,
                        speed_ramp: None,
                        payload: ClipKind::Grade {
                            grade: ColorGrade {
                                lut_path: Some("s3://solaris-media/studio/luts/film.cube".into()),
                                ..ColorGrade::default()
                            },
                        },
                    },
                },
                TimelineCommand::SetColorGrade {
                    track_id: Some(grade_track_id),
                    clip_id: Some("grade-1".into()),
                    grade: ColorGrade {
                        lut_path: Some("s3://solaris-media/studio/luts/film.cube".into()),
                        ..ColorGrade::default()
                    },
                },
            ],
            summary: Some("s3 batch".into()),
        };
        let batch_body = serde_json::to_string(&serde_json::json!({
            "command": batch_op,
            "meta": { "agent_id": "agent", "role": "user" }
        }))
        .unwrap();
        let batch_res = s3_app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/ops", s3_proj.id))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(batch_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        let batch_status = batch_res.status();
        let batch_text = String::from_utf8_lossy(
            &axum::body::to_bytes(batch_res.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .to_string();
        assert_eq!(batch_status, StatusCode::OK, "batch response: {batch_text}");
        assert_eq!(get_count.load(Ordering::SeqCst), 0);
        // 4 total path refs deduplicated to 3 unique S3 keys: clip.mp4, clip_proxy.mp4, film.cube
        assert_eq!(head_count.swap(0, Ordering::SeqCst), 3);
        assert!(!s3_ws.join(".s3-cache").exists());

        // UpdateMediaIntelligence validates proxy_path via HEAD with 0 GETs
        let intel_body = serde_json::to_string(&serde_json::json!({
            "command": TimelineCommand::UpdateMediaIntelligence {
                media_id: "s3-m1".into(),
                intelligence: intel_with_proxy,
            },
            "meta": { "agent_id": "agent", "role": "user" }
        }))
        .unwrap();
        let intel_res = s3_app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{}/ops", s3_proj.id))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(intel_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(intel_res.status(), StatusCode::OK);
        assert_eq!(get_count.load(Ordering::SeqCst), 0);
        assert_eq!(head_count.swap(0, Ordering::SeqCst), 1);
        assert!(!s3_ws.join(".s3-cache").exists());

        // SolarisBackend::apply_op on S3 workspace uses HEAD with 0 GETs
        s3_state
            .apply_op(
                &s3_proj.id,
                TimelineCommand::AddMedia {
                    asset: MediaAsset {
                        id: "s3-m2".into(),
                        name: "clip2.mp4".into(),
                        kind: MediaKind::Video,
                        role_hint: "b_roll".into(),
                        path: "s3://solaris-media/studio/uploads/clip2.mp4".into(),
                        added_at: Utc::now(),
                        intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
                    },
                },
                CommandMeta::default(),
            )
            .await
            .expect("S3 SolarisBackend::apply_op succeeds via HEAD");
        assert_eq!(get_count.load(Ordering::SeqCst), 0);
        assert_eq!(head_count.swap(0, Ordering::SeqCst), 1);
        assert!(!s3_ws.join(".s3-cache").exists());

        // S3 error status code preservation (403, 404, 400)
        let s3_error_cases = [
            (
                "s3://wrong-bucket/studio/uploads/clip.mp4",
                StatusCode::FORBIDDEN,
                0,
            ),
            ("../outside_secret.txt", StatusCode::FORBIDDEN, 0),
            ("agent_credentials.json", StatusCode::FORBIDDEN, 0),
            ("uploads", StatusCode::BAD_REQUEST, 0),
            (
                "s3://solaris-media/studio/uploads/missing.mp4",
                StatusCode::NOT_FOUND,
                1,
            ),
            (
                "s3://solaris-media/studio/uploads/forbidden.mp4",
                StatusCode::FORBIDDEN,
                1,
            ),
        ];
        for (path, expected_status, expected_heads) in s3_error_cases {
            head_count.store(0, Ordering::SeqCst);
            let brand_res = s3_app
                .clone()
                .oneshot(
                    HttpRequest::builder()
                        .method("POST")
                        .uri("/api/v1/brands")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            serde_json::to_string(&make_brand("s3-err", path, None, None)).unwrap(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                brand_res.status(),
                expected_status,
                "POST /api/v1/brands on S3 for '{path}'"
            );
            assert_eq!(head_count.swap(0, Ordering::SeqCst), expected_heads);

            let op_res = s3_app
                .clone()
                .oneshot(
                    HttpRequest::builder()
                        .method("POST")
                        .uri(format!("/api/v1/projects/{}/ops", s3_proj.id))
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(make_add_media_op(path)))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                op_res.status(),
                expected_status,
                "POST /ops on S3 for '{path}'"
            );
            assert_eq!(head_count.swap(0, Ordering::SeqCst), expected_heads);
        }
        assert_eq!(get_count.load(Ordering::SeqCst), 0);
        assert!(!s3_ws.join(".s3-cache").exists());

        mock_server.abort();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn whisper_model_discovery_coalesces_concurrent_health_and_agent_status_requests() {
        let dir = std::env::temp_dir().join(format!(
            "solaris_srv_whisper_concurrent_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");
        let app = build_router(state.clone());
        assert_eq!(state.whisper_model_discovery_scans(), 0);

        let mut handles = Vec::with_capacity(20);
        for idx in 0..20 {
            let app = app.clone();
            let uri = if idx % 2 == 0 {
                "/api/v1/health"
            } else {
                "/api/v1/agent/status"
            };
            handles.push(tokio::spawn(async move {
                let res = app
                    .oneshot(HttpRequest::builder().uri(uri).body(Body::empty()).unwrap())
                    .await
                    .unwrap();
                assert_eq!(res.status(), StatusCode::OK);
            }));
        }

        for handle in handles {
            handle.await.expect("request task succeeded");
        }

        assert_eq!(
            state.whisper_model_discovery_scans(),
            1,
            "20 concurrent health/agent status requests within TTL should perform at most 1 scan"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn whisper_model_discovery_detects_new_model_after_ttl_or_forced_refresh() {
        let dir = std::env::temp_dir().join(format!(
            "solaris_srv_whisper_refresh_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");
        state.set_whisper_model_cache_ttl_for_test(std::time::Duration::from_millis(40));
        let app = build_router(state.clone());

        // Prime cache before model file exists.
        let initial = state.discover_whisper_model_cached(false).await;
        assert_eq!(state.whisper_model_discovery_scans(), 1);

        // Add <workspace>/models/ggml-base.bin while cache is still warm.
        let models_dir = state.inner.workspace_dir.join("models");
        std::fs::create_dir_all(&models_dir).expect("create models dir");
        let model_path = models_dir.join("ggml-base.bin");
        std::fs::write(&model_path, b"fake-ggml-base").expect("write model");

        // Forced refresh (used by transcribe_media fallback) detects the new model immediately.
        let forced = state.discover_whisper_model_cached(true).await;
        assert_eq!(forced.as_deref(), Some(model_path.as_path()));
        assert_eq!(state.whisper_model_discovery_scans(), 2);

        // Remove model and verify cached result stays warm within TTL, then updates after TTL expiry.
        std::fs::remove_file(&model_path).expect("remove model");
        let still_cached = state.discover_whisper_model_cached(false).await;
        assert_eq!(still_cached.as_deref(), Some(model_path.as_path()));
        assert_eq!(state.whisper_model_discovery_scans(), 2);

        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        let after_removal = state.discover_whisper_model_cached(false).await;
        assert_eq!(after_removal, initial);
        assert_eq!(state.whisper_model_discovery_scans(), 3);

        // Re-add model and verify GET /api/v1/health and GET /api/v1/agent/status pick it up after TTL expiry.
        std::fs::write(&model_path, b"fake-ggml-base").expect("re-write model");
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;

        let health_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(health_res.status(), StatusCode::OK);
        let health_body = axum::body::to_bytes(health_res.into_body(), usize::MAX)
            .await
            .unwrap();
        let health_json: serde_json::Value = serde_json::from_slice(&health_body).unwrap();
        assert_eq!(health_json["toolchain"]["whisper_model_ready"], true);

        let status_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/api/v1/agent/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(status_res.status(), StatusCode::OK);
        let status_body = axum::body::to_bytes(status_res.into_body(), usize::MAX)
            .await
            .unwrap();
        let status_json: serde_json::Value = serde_json::from_slice(&status_body).unwrap();
        assert_eq!(status_json["whisper_model_ready"], true);
        assert_eq!(state.whisper_model_discovery_scans(), 4);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn whisper_model_discovery_100_consecutive_health_and_agent_status_calls_scan_once() {
        let dir = std::env::temp_dir().join(format!(
            "solaris_srv_whisper_100x_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");
        let app = build_router(state.clone());

        let health_start = std::time::Instant::now();
        for _ in 0..100 {
            let res = app
                .clone()
                .oneshot(
                    HttpRequest::builder()
                        .uri("/api/v1/health")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK);
        }
        let health_elapsed = health_start.elapsed();
        let scans_after_health = state.whisper_model_discovery_scans();
        assert_eq!(scans_after_health, 1);

        let status_start = std::time::Instant::now();
        for _ in 0..100 {
            let res = app
                .clone()
                .oneshot(
                    HttpRequest::builder()
                        .uri("/api/v1/agent/status")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK);
        }
        let status_elapsed = status_start.elapsed();
        let scans_after_status = state.whisper_model_discovery_scans();
        assert_eq!(scans_after_status, 1);

        eprintln!(
            "100x GET /api/v1/health: {:?} (scans={}), 100x GET /api/v1/agent/status: {:?} (total_scans={})",
            health_elapsed, scans_after_health, status_elapsed, scans_after_status
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
