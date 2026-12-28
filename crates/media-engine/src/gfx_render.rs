use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak, mpsc};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use ring::digest;
use serde::{Deserialize, Serialize};
use serde_json::json;
use solaris_core_ir::{
    BrandTokens, CaptionBlock, CaptionPreset, Clip, ClipKind, Project, QaSeverity, SavedCodeAsset,
    TrackKind,
};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::error::MediaError;
use crate::ffmpeg::MediaToolchain;
use crate::frames::{decode_png_rgba, encode_png_rgba};

const CHROMIUM_CAPTURE_TIMEOUT: Duration = Duration::from_secs(15);
const CHROMIUM_CDP_STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_MAX_ANIMATED_FRAMES: usize = 180;
const MAX_WS_FRAME_BYTES: usize = 128 * 1024 * 1024;
const GSAP_MIN_JS: &str = include_str!("../vendor/gsap.min.js");
const GFX_HARNESS_CSP: &str = include_str!("../../core-ir/data/gfx_harness_csp.txt");
const GFX_HARNESS_RESET_CSS: &str = include_str!("../../core-ir/data/gfx_harness_reset.css");
const GFX_HARNESS_PRE_BODY_JS: &str = include_str!("../../core-ir/data/gfx_harness_pre_body.js");
const GFX_HARNESS_SEEK_RUNTIME_JS: &str =
    include_str!("../../core-ir/data/gfx_harness_seek_runtime.js");
const SORA_WOFF2_BYTES: &[u8] = include_bytes!("../vendor/sora-latin-wght-normal.woff2");
const INSTRUMENT_SERIF_REGULAR_WOFF2_BYTES: &[u8] =
    include_bytes!("../vendor/instrument-serif-latin-400-normal.woff2");
const INSTRUMENT_SERIF_ITALIC_WOFF2_BYTES: &[u8] =
    include_bytes!("../vendor/instrument-serif-latin-400-italic.woff2");
const INTER_WOFF2_BYTES: &[u8] = include_bytes!("../vendor/inter-latin-wght-normal.woff2");
const JETBRAINS_MONO_WOFF2_BYTES: &[u8] =
    include_bytes!("../vendor/jetbrains-mono-latin-wght-normal.woff2");

#[derive(Debug, Clone, PartialEq)]
pub struct BrandFontData {
    pub family: String,
    pub mime: String,
    pub data_base64: String,
}

pub type BrandFontFace = BrandFontData;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayRenderProgress {
    pub completed_frames: usize,
    pub total_frames: usize,
    pub stage_label: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OverlayImageSpec {
    pub path: PathBuf,
    pub start_sec: f64,
    pub end_sec: f64,
    pub is_sequence: bool,
    pub is_concat: bool,
    pub fps: Option<f64>,
}

impl OverlayImageSpec {
    pub fn single(path: PathBuf, start_sec: f64, end_sec: f64) -> Self {
        Self {
            path,
            start_sec,
            end_sec,
            is_sequence: false,
            is_concat: false,
            fps: None,
        }
    }

    pub fn sequence(pattern: PathBuf, start_sec: f64, end_sec: f64, fps: f64) -> Self {
        Self {
            path: pattern,
            start_sec,
            end_sec,
            is_sequence: true,
            is_concat: false,
            fps: Some(fps),
        }
    }

    pub fn concat(playlist_path: PathBuf, start_sec: f64, end_sec: f64) -> Self {
        Self {
            path: playlist_path,
            start_sec,
            end_sec,
            is_sequence: false,
            is_concat: true,
            fps: None,
        }
    }
}

/// RAII guard ensuring spawned Chromium processes are always killed & reaped on drop.
struct ChildGuard {
    child: Option<Child>,
}

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn as_mut(&mut self) -> Option<&mut Child> {
        self.child.as_mut()
    }

    fn mark_reaped(&mut self) {
        self.child = None;
    }

    fn wait_gracefully(&mut self, timeout: Duration) {
        let Some(child) = self.child.as_mut() else {
            return;
        };
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            match child.try_wait() {
                Ok(Some(_)) => {
                    self.child = None;
                    return;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(_) => break,
            }
        }
    }

    fn kill_and_wait(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.kill_and_wait();
    }
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        for attempt in 0..8u64 {
            match fs::remove_dir_all(&self.0) {
                Ok(()) => return,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
                Err(_) if attempt < 7 => {
                    std::thread::sleep(Duration::from_millis(25 * (attempt + 1)));
                }
                Err(_) => return,
            }
        }
    }
}

/// Minimal, self-contained RFC 6455 WebSocket client over `TcpStream` for local CDP.
struct CdpWebSocket {
    stream: TcpStream,
    read_buf: Vec<u8>,
}

impl CdpWebSocket {
    fn connect(port: u16, ws_path: &str) -> Result<Self, MediaError> {
        let addr: SocketAddr = ([127, 0, 0, 1], port).into();
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
            .map_err(|e| MediaError::ProcessFailed(format!("CDP TCP connect failed: {e}")))?;
        let _ = stream.set_read_timeout(Some(CHROMIUM_CAPTURE_TIMEOUT));
        let _ = stream.set_write_timeout(Some(CHROMIUM_CAPTURE_TIMEOUT));
        let _ = stream.set_nodelay(true);

        let ws_key = BASE64_STANDARD.encode(Uuid::new_v4().into_bytes());
        let mut accept_in = String::with_capacity(ws_key.len() + 36);
        accept_in.push_str(&ws_key);
        accept_in.push_str("258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
        let expected_accept = BASE64_STANDARD.encode(
            digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, accept_in.as_bytes()).as_ref(),
        );

        let req = format!(
            "GET {ws_path} HTTP/1.1\r\n\
             Host: 127.0.0.1:{port}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {ws_key}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).map_err(|e| {
            MediaError::ProcessFailed(format!("CDP WS handshake write failed: {e}"))
        })?;
        let _ = stream.flush();

        let mut buf = Vec::with_capacity(1024);
        let mut chunk = [0u8; 1024];
        let header_end = loop {
            let n = stream.read(&mut chunk).map_err(|e| {
                MediaError::ProcessFailed(format!("CDP WS handshake read failed: {e}"))
            })?;
            if n == 0 {
                return Err(MediaError::ProcessFailed(
                    "CDP WS closed during handshake".to_string(),
                ));
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
            if buf.len() > 64 * 1024 {
                return Err(MediaError::ProcessFailed(
                    "CDP WS handshake response headers too large".to_string(),
                ));
            }
        };

        let header_str = String::from_utf8_lossy(&buf[..header_end]);
        let mut lines = header_str.lines();
        let status_line = lines.next().unwrap_or("");
        if !status_line.contains("101") {
            return Err(MediaError::ProcessFailed(format!(
                "CDP WS upgrade rejected: {status_line}"
            )));
        }
        let accept_ok = lines.any(|l| {
            l.split_once(':').is_some_and(|(k, v)| {
                k.eq_ignore_ascii_case("sec-websocket-accept") && v.trim() == expected_accept
            })
        });
        if !accept_ok {
            return Err(MediaError::ProcessFailed(
                "CDP WS Sec-WebSocket-Accept mismatch".to_string(),
            ));
        }

        let trailing = buf[header_end..].to_vec();
        Ok(Self {
            stream,
            read_buf: trailing,
        })
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), MediaError> {
        let mut frame = Vec::with_capacity(14 + payload.len());
        frame.push(0x80 | (opcode & 0x0f));
        let len = payload.len();
        if len < 126 {
            frame.push(0x80 | (len as u8));
        } else if len <= 65_535 {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        let mask_uuid = Uuid::new_v4();
        let mask = &mask_uuid.as_bytes()[..4];
        frame.extend_from_slice(mask);
        for (i, &b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i & 3]);
        }
        self.stream
            .write_all(&frame)
            .map_err(|e| MediaError::ProcessFailed(format!("CDP WS send failed: {e}")))?;
        let _ = self.stream.flush();
        Ok(())
    }

    fn send_text(&mut self, text: &str) -> Result<(), MediaError> {
        self.send_frame(0x1, text.as_bytes())
    }

    fn read_exact_bytes(&mut self, count: usize) -> Result<Vec<u8>, MediaError> {
        while self.read_buf.len() < count {
            let mut tmp = [0u8; 8192];
            let n = self
                .stream
                .read(&mut tmp)
                .map_err(|e| MediaError::ProcessFailed(format!("CDP WS read failed: {e}")))?;
            if n == 0 {
                return Err(MediaError::ProcessFailed(
                    "CDP WS connection closed unexpectedly".to_string(),
                ));
            }
            self.read_buf.extend_from_slice(&tmp[..n]);
        }
        let out: Vec<u8> = self.read_buf.drain(..count).collect();
        Ok(out)
    }

    fn read_text_message(&mut self) -> Result<String, MediaError> {
        let mut assembled = Vec::new();
        loop {
            let hdr = self.read_exact_bytes(2)?;
            let fin = (hdr[0] & 0x80) != 0;
            let opcode = hdr[0] & 0x0f;
            let masked = (hdr[1] & 0x80) != 0;
            let len7 = (hdr[1] & 0x7f) as u64;

            let payload_len = if len7 == 126 {
                let ext = self.read_exact_bytes(2)?;
                u16::from_be_bytes([ext[0], ext[1]]) as usize
            } else if len7 == 127 {
                let ext = self.read_exact_bytes(8)?;
                let len64 = u64::from_be_bytes([
                    ext[0], ext[1], ext[2], ext[3], ext[4], ext[5], ext[6], ext[7],
                ]);
                if len64 > MAX_WS_FRAME_BYTES as u64 {
                    return Err(MediaError::ProcessFailed(format!(
                        "CDP WS frame exceeds maximum allowed size ({len64} bytes)"
                    )));
                }
                len64 as usize
            } else {
                len7 as usize
            };

            let mask_key = if masked {
                let m = self.read_exact_bytes(4)?;
                Some([m[0], m[1], m[2], m[3]])
            } else {
                None
            };

            let mut payload = if payload_len > 0 {
                self.read_exact_bytes(payload_len)?
            } else {
                Vec::new()
            };
            if let Some(m) = mask_key {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= m[i & 3];
                }
            }

            match opcode {
                0x9 => {
                    // Ping -> reply with Pong
                    self.send_frame(0xA, &payload)?;
                    continue;
                }
                0xA => continue, // Pong
                0x8 => {
                    return Err(MediaError::ProcessFailed(
                        "CDP WS peer sent close frame".to_string(),
                    ));
                }
                0x1 | 0x0 => {
                    assembled.extend_from_slice(&payload);
                    if fin {
                        return String::from_utf8(assembled).map_err(|e| {
                            MediaError::ParseError(format!("invalid UTF-8 in CDP message: {e}"))
                        });
                    }
                }
                _ => {
                    if fin && !assembled.is_empty() {
                        return String::from_utf8(assembled).map_err(|e| {
                            MediaError::ParseError(format!("invalid UTF-8 in CDP message: {e}"))
                        });
                    }
                }
            }
        }
    }
}

/// Persistent headless Chromium CDP session reused across all clips/frames in a job.
/// Drop order: close WebSocket first, kill & reap Chromium second, remove profile dir last.
struct ChromiumCdpSession {
    ws: CdpWebSocket,
    _child: ChildGuard,
    _profile_dir: TempDirGuard,
    next_id: u64,
    viewport: (u32, u32, f64),
}

impl Drop for ChromiumCdpSession {
    fn drop(&mut self) {
        // Ask Chromium to shut down its browser + helper subprocesses cleanly before
        // ChildGuard force-kills and TempDirGuard deletes the profile directory.
        let _ = self.send_command_no_wait("Browser.close", json!({}));
        self._child.wait_gracefully(Duration::from_millis(250));
    }
}

impl ChromiumCdpSession {
    fn launch(chrome: &Path, width: u32, height: u32, temp_dir: &Path) -> Result<Self, MediaError> {
        let profile_path = temp_dir.join(format!("chrome-profile-{}", Uuid::new_v4()));
        fs::create_dir_all(&profile_path)?;
        let profile_guard = TempDirGuard(profile_path.clone());

        let user_data_arg = format!("--user-data-dir={}", profile_path.to_string_lossy());
        let size_arg = format!("--window-size={width},{height}");

        let mut cmd = Command::new(chrome);
        cmd.args([
            "--headless=new",
            &user_data_arg,
            "--remote-debugging-port=0",
            "--disable-gpu",
            "--hide-scrollbars",
            "--disable-dev-shm-usage",
            "--disable-background-networking",
            "--disable-component-update",
            "--disable-extensions",
            "--disable-sync",
            "--metrics-recording-only",
            "--mute-audio",
            "--no-first-run",
            "--no-default-browser-check",
            "--no-pings",
            "--proxy-server=http://127.0.0.1:1",
            "--proxy-bypass-list=<-loopback>",
            "--host-resolver-rules=MAP * ~NOTFOUND",
            &size_arg,
        ]);
        if should_use_chrome_no_sandbox() {
            cmd.arg("--no-sandbox");
        }
        cmd.arg("about:blank");
        cmd.stdout(Stdio::null());
        cmd.stderr(Stdio::piped());

        let mut child = cmd.spawn().map_err(|e| {
            MediaError::ProcessFailed(format!(
                "failed to spawn headless Chromium '{}': {e}",
                chrome.display()
            ))
        })?;
        let stderr = child.stderr.take().ok_or_else(|| {
            MediaError::ProcessFailed("headless Chromium stderr pipe unavailable".to_string())
        })?;
        let child_guard = ChildGuard::new(child);

        // Drain stderr continuously on a background thread while extracting the DevTools WS URL
        let (tx, rx) = mpsc::channel::<Result<u16, String>>();
        std::thread::spawn(move || {
            let reader = BufReader::new(stderr);
            let mut sent = false;
            let mut tail = String::new();
            for line in reader.lines().map_while(Result::ok) {
                if !sent && let Some(port) = parse_devtools_port(&line) {
                    let _ = tx.send(Ok(port));
                    sent = true;
                }
                if tail.len() < 4096 {
                    tail.push_str(&line);
                    tail.push('\n');
                }
            }
            if !sent {
                let _ = tx.send(Err(tail));
            }
        });

        let port = match rx.recv_timeout(CHROMIUM_CDP_STARTUP_TIMEOUT) {
            Ok(Ok(p)) => p,
            Ok(Err(stderr_log)) => {
                return Err(MediaError::ProcessFailed(format!(
                    "headless Chromium exited before DevTools port opened: {}",
                    stderr_log.trim()
                )));
            }
            Err(_) => {
                return Err(MediaError::ProcessFailed(
                    "timed out waiting for headless Chromium DevTools port".to_string(),
                ));
            }
        };

        let page_ws_path = discover_page_ws_path(port)?;
        let ws = CdpWebSocket::connect(port, &page_ws_path)?;

        let mut session = Self {
            _child: child_guard,
            _profile_dir: profile_guard,
            ws,
            next_id: 1,
            viewport: (width, height, 1.0),
        };

        // Configure offline network isolation, navigation lockdown, transparent RGBA background, and exact viewport
        session.send_command("Page.enable", json!({}))?;
        session.send_command("Page.setLifecycleEventsEnabled", json!({ "enabled": true }))?;
        session.send_command("Network.enable", json!({}))?;
        session.send_command(
            "Network.setBlockedURLs",
            json!({
                "urls": ["file://*", "http://*/*", "https://*/*", "ws://*/*", "wss://*/*"]
            }),
        )?;
        session.send_command(
            "Fetch.enable",
            json!({
                "patterns": [{ "urlPattern": "*", "requestStage": "Request" }]
            }),
        )?;
        session.send_command(
            "Emulation.setDefaultBackgroundColorOverride",
            json!({
                "color": { "r": 0, "g": 0, "b": 0, "a": 0 }
            }),
        )?;
        session.send_command(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": width,
                "height": height,
                "deviceScaleFactor": 1,
                "mobile": false
            }),
        )?;

        Ok(session)
    }

    fn set_viewport(&mut self, css_w: u32, css_h: u32, dpr: f64) -> Result<(), MediaError> {
        if self.viewport.0 == css_w
            && self.viewport.1 == css_h
            && (self.viewport.2 - dpr).abs() < 1e-4
        {
            return Ok(());
        }
        self.send_command(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": css_w,
                "height": css_h,
                "deviceScaleFactor": dpr,
                "mobile": false
            }),
        )?;
        self.viewport = (css_w, css_h, dpr);
        Ok(())
    }

    fn send_command_no_wait(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<(), MediaError> {
        let id = self.next_id;
        self.next_id += 1;
        let payload = json!({
            "id": id,
            "method": method,
            "params": params,
        })
        .to_string();
        self.ws.send_text(&payload)
    }

    fn handle_cdp_event(&mut self, val: &serde_json::Value) -> Result<(), MediaError> {
        let Some(method) = val.get("method").and_then(|m| m.as_str()) else {
            return Ok(());
        };
        match method {
            "Fetch.requestPaused" => {
                if let Some(params) = val.get("params")
                    && let Some(request_id) = params.get("requestId").and_then(|v| v.as_str())
                {
                    let url = params
                        .get("request")
                        .and_then(|r| r.get("url"))
                        .and_then(|u| u.as_str())
                        .unwrap_or("");
                    if is_allowed_overlay_url(url) {
                        self.send_command_no_wait(
                            "Fetch.continueRequest",
                            json!({ "requestId": request_id }),
                        )?;
                    } else {
                        self.send_command_no_wait(
                            "Fetch.failRequest",
                            json!({
                                "requestId": request_id,
                                "errorReason": "BlockedByClient",
                            }),
                        )?;
                    }
                }
            }
            "Page.frameRequestedNavigation" => {
                let url = val
                    .get("params")
                    .and_then(|p| p.get("url"))
                    .and_then(|u| u.as_str())
                    .unwrap_or("");
                if !url.is_empty() && !is_allowed_overlay_url(url) {
                    let _ = self.send_command_no_wait("Page.stopLoading", json!({}));
                }
            }
            "Page.frameNavigated" => {
                if let Some(frame) = val.get("params").and_then(|p| p.get("frame")) {
                    let is_top_level = frame.get("parentId").is_none();
                    let url = frame.get("url").and_then(|u| u.as_str()).unwrap_or("");
                    if is_top_level && !url.is_empty() && !is_allowed_overlay_url(url) {
                        let _ = self.send_command_no_wait("Page.stopLoading", json!({}));
                        return Err(MediaError::ProcessFailed(format!(
                            "blocked forbidden top-level navigation to '{url}'"
                        )));
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn send_command(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, MediaError> {
        let id = self.next_id;
        self.next_id += 1;
        let payload = json!({
            "id": id,
            "method": method,
            "params": params,
        })
        .to_string();
        self.ws.send_text(&payload)?;

        let deadline = Instant::now() + CHROMIUM_CAPTURE_TIMEOUT;
        while Instant::now() < deadline {
            let msg = self.ws.read_text_message()?;
            let val: serde_json::Value = serde_json::from_str(&msg)
                .map_err(|e| MediaError::ParseError(format!("invalid CDP JSON: {e}")))?;
            if val.get("id").and_then(|v| v.as_u64()) == Some(id) {
                if let Some(err) = val.get("error") {
                    return Err(MediaError::ProcessFailed(format!(
                        "CDP {method} failed: {err}"
                    )));
                }
                return Ok(val
                    .get("result")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null));
            }
            self.handle_cdp_event(&val)?;
        }
        Err(MediaError::ProcessFailed(format!(
            "timed out waiting for CDP response to {method}"
        )))
    }

    fn assert_opaque_origin_frame(&mut self) -> Result<(), MediaError> {
        let tree = self.send_command("Page.getFrameTree", json!({}))?;
        let url = tree
            .get("frameTree")
            .and_then(|t| t.get("frame"))
            .and_then(|f| f.get("url"))
            .and_then(|u| u.as_str())
            .unwrap_or("");
        if !is_allowed_overlay_url(url) {
            let _ = self.send_command_no_wait("Page.stopLoading", json!({}));
            return Err(MediaError::ProcessFailed(format!(
                "refused non-opaque top-level frame URL '{url}'"
            )));
        }
        Ok(())
    }

    /// Resets a pooled CDP session to the target viewport and `about:blank` while preserving
    /// `Network.setBlockedURLs` / `Fetch.enable` isolation and verifying opaque-origin framing.
    fn reset_for_audit(&mut self, css_w: u32, css_h: u32, dpr: f64) -> Result<(), MediaError> {
        self.set_viewport(css_w, css_h, dpr)?;
        let _ = self.navigate_url_and_wait("about:blank")?;
        self.assert_opaque_origin_frame()?;
        Ok(())
    }

    fn load_html(&mut self, html: &str) -> Result<(), MediaError> {
        let frame_id = self.navigate_url_and_wait("about:blank")?;
        self.send_command(
            "Page.setDocumentContent",
            json!({
                "frameId": frame_id,
                "html": html,
            }),
        )?;
        // Ensure bundled Sora & brand @font-face fonts have finished decoding before capture
        let _ = self.evaluate_js(
            "document.fonts ? document.fonts.ready.then(function(){ return true; }) : true",
        );
        self.assert_opaque_origin_frame()?;
        Ok(())
    }

    fn navigate_html_in_memory(&mut self, html: &str) -> Result<(), MediaError> {
        self.load_html(html)
    }

    fn navigate_url_and_wait(&mut self, url: &str) -> Result<String, MediaError> {
        if !is_allowed_overlay_url(url) {
            return Err(MediaError::ProcessFailed(format!(
                "blocked forbidden CDP navigation URL '{url}'"
            )));
        }
        let id = self.next_id;
        self.next_id += 1;
        let payload = json!({
            "id": id,
            "method": "Page.navigate",
            "params": { "url": url },
        })
        .to_string();
        self.ws.send_text(&payload)?;

        let mut got_reply = false;
        let mut got_load = false;
        let mut frame_id = String::new();
        let deadline = Instant::now() + CHROMIUM_CAPTURE_TIMEOUT;
        while !(got_reply && got_load) && Instant::now() < deadline {
            let msg = self.ws.read_text_message()?;
            let val: serde_json::Value = serde_json::from_str(&msg)
                .map_err(|e| MediaError::ParseError(format!("invalid CDP JSON: {e}")))?;
            if val.get("id").and_then(|v| v.as_u64()) == Some(id) {
                if let Some(err) = val.get("error") {
                    return Err(MediaError::ProcessFailed(format!(
                        "CDP Page.navigate failed: {err}"
                    )));
                }
                if let Some(err_text) = val
                    .get("result")
                    .and_then(|r| r.get("errorText"))
                    .and_then(|s| s.as_str())
                    .filter(|s| !s.is_empty())
                {
                    return Err(MediaError::ProcessFailed(format!(
                        "CDP Page.navigate errorText: {err_text}"
                    )));
                }
                if let Some(fid) = val
                    .get("result")
                    .and_then(|r| r.get("frameId"))
                    .and_then(|s| s.as_str())
                {
                    frame_id = fid.to_string();
                }
                got_reply = true;
            } else {
                if val.get("method").and_then(|m| m.as_str()) == Some("Page.loadEventFired") {
                    got_load = true;
                }
                self.handle_cdp_event(&val)?;
            }
        }
        if !(got_reply && got_load) {
            return Err(MediaError::ProcessFailed(
                "timed out waiting for Page.loadEventFired".to_string(),
            ));
        }

        if frame_id.is_empty() {
            let tree = self.send_command("Page.getFrameTree", json!({}))?;
            frame_id = tree
                .get("frameTree")
                .and_then(|t| t.get("frame"))
                .and_then(|f| f.get("id"))
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_string();
        }
        if frame_id.is_empty() {
            return Err(MediaError::ProcessFailed(
                "CDP Page.navigate did not return a main frameId".to_string(),
            ));
        }
        Ok(frame_id)
    }

    fn evaluate_js(&mut self, expression: &str) -> Result<serde_json::Value, MediaError> {
        let res = self.send_command(
            "Runtime.evaluate",
            json!({
                "expression": expression,
                "awaitPromise": true,
                "returnByValue": true,
            }),
        )?;
        if let Some(exc) = res.get("exceptionDetails") {
            return Err(MediaError::ProcessFailed(format!(
                "CDP Runtime.evaluate exception: {exc}"
            )));
        }
        Ok(res)
    }

    fn capture_png_bytes(&mut self) -> Result<Vec<u8>, MediaError> {
        self.assert_opaque_origin_frame()?;
        let res = self.send_command(
            "Page.captureScreenshot",
            json!({
                "format": "png",
                "fromSurface": true,
                "optimizeForSpeed": true,
            }),
        )?;
        let b64 = res
            .get("data")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                MediaError::ProcessFailed("CDP Page.captureScreenshot returned empty data".into())
            })?;
        let png_bytes = BASE64_STANDARD
            .decode(b64)
            .map_err(|e| MediaError::ParseError(format!("failed to decode CDP PNG base64: {e}")))?;
        if png_bytes.is_empty() {
            return Err(MediaError::ProcessFailed(
                "CDP Page.captureScreenshot decoded to 0 bytes".to_string(),
            ));
        }
        Ok(png_bytes)
    }

    fn capture_png(&mut self, png_path: &Path) -> Result<(), MediaError> {
        let png_bytes = self.capture_png_bytes()?;
        fs::write(png_path, &png_bytes)?;
        Ok(())
    }
}

fn is_allowed_overlay_url(url: &str) -> bool {
    let trimmed = url.trim();
    trimmed.eq_ignore_ascii_case("about:blank")
        || (trimmed.len() >= 5 && trimmed[..5].eq_ignore_ascii_case("data:"))
}

fn parse_devtools_port(line: &str) -> Option<u16> {
    let idx = line.find("DevTools listening on ws://")?;
    let rest = &line[idx + "DevTools listening on ws://".len()..];
    let authority = rest.split('/').next()?;
    let (_host, port_str) = authority.rsplit_once(':')?;
    port_str.trim().parse::<u16>().ok()
}

const MAX_CDP_HTTP_BODY_BYTES: usize = 8 * 1024 * 1024;

fn decode_chunked_body(raw: &[u8]) -> Result<Vec<u8>, MediaError> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    loop {
        let Some(rel_crlf) = raw[pos..].windows(2).position(|w| w == b"\r\n") else {
            return Err(MediaError::ParseError(
                "truncated chunked CDP HTTP response".to_string(),
            ));
        };
        let size_line = std::str::from_utf8(&raw[pos..pos + rel_crlf])
            .map_err(|e| MediaError::ParseError(format!("invalid chunk size line: {e}")))?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(size_hex, 16)
            .map_err(|e| MediaError::ParseError(format!("invalid chunk size '{size_hex}': {e}")))?;
        pos += rel_crlf + 2;
        if chunk_len == 0 {
            return Ok(out);
        }
        if pos + chunk_len + 2 > raw.len() {
            return Err(MediaError::ParseError(
                "incomplete chunk payload in CDP HTTP response".to_string(),
            ));
        }
        if out.len() + chunk_len > MAX_CDP_HTTP_BODY_BYTES {
            return Err(MediaError::ParseError(
                "chunked CDP HTTP response exceeded size limit".to_string(),
            ));
        }
        out.extend_from_slice(&raw[pos..pos + chunk_len]);
        pos += chunk_len + 2;
    }
}

/// Reads a single HTTP/1.x response respecting `Content-Length` and `Transfer-Encoding: chunked`
/// without waiting for TCP EOF (Chromium's DevTools HTTP server ignores `Connection: close` and
/// keeps the socket open, so `read_to_end` always stalls until read timeout).
fn read_http_response_body(stream: &mut impl Read) -> Result<(u16, Vec<u8>), MediaError> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = stream
            .read(&mut tmp)
            .map_err(|e| MediaError::ProcessFailed(format!("CDP HTTP read failed: {e}")))?;
        if n == 0 {
            return Err(MediaError::ParseError(
                "malformed CDP HTTP response (EOF before headers)".to_string(),
            ));
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > 64 * 1024 {
            return Err(MediaError::ParseError(
                "CDP HTTP response headers exceeded 64 KiB".to_string(),
            ));
        }
    };

    let header_str = std::str::from_utf8(&buf[..header_end - 4])
        .map_err(|e| MediaError::ParseError(format!("non-UTF8 CDP HTTP headers: {e}")))?;
    let mut lines = header_str.lines();
    let status_line = lines.next().unwrap_or("");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| {
            MediaError::ParseError(format!("invalid CDP HTTP status line: {status_line}"))
        })?;

    let mut content_length: Option<usize> = None;
    let mut is_chunked = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse::<usize>().ok();
            } else if k.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
            {
                is_chunked = true;
            }
        }
    }

    let mut body = buf[header_end..].to_vec();
    if let Some(expected_len) = content_length {
        if expected_len > MAX_CDP_HTTP_BODY_BYTES {
            return Err(MediaError::ParseError(format!(
                "CDP HTTP body exceeds max size ({expected_len} bytes)"
            )));
        }
        while body.len() < expected_len {
            let need = (expected_len - body.len()).min(tmp.len());
            let n = stream.read(&mut tmp[..need]).map_err(|e| {
                MediaError::ProcessFailed(format!("CDP HTTP body read failed: {e}"))
            })?;
            if n == 0 {
                return Err(MediaError::ParseError(format!(
                    "truncated CDP HTTP body (got {} of {expected_len} bytes)",
                    body.len()
                )));
            }
            body.extend_from_slice(&tmp[..n]);
        }
        body.truncate(expected_len);
        return Ok((status_code, body));
    }

    if is_chunked {
        loop {
            if let Ok(decoded) = decode_chunked_body(&body) {
                return Ok((status_code, decoded));
            }
            let n = stream.read(&mut tmp).map_err(|e| {
                MediaError::ProcessFailed(format!("CDP HTTP chunk read failed: {e}"))
            })?;
            if n == 0 {
                return Ok((status_code, decode_chunked_body(&body)?));
            }
            body.extend_from_slice(&tmp[..n]);
            if body.len() > MAX_CDP_HTTP_BODY_BYTES {
                return Err(MediaError::ParseError(
                    "chunked CDP HTTP response exceeded size limit".to_string(),
                ));
            }
        }
    }

    stream
        .read_to_end(&mut body)
        .map_err(|e| MediaError::ProcessFailed(format!("CDP HTTP read failed: {e}")))?;
    Ok((status_code, body))
}

fn cdp_http_json(port: u16, method: &str, path: &str) -> Result<serde_json::Value, MediaError> {
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
        .map_err(|e| MediaError::ProcessFailed(format!("CDP HTTP connect failed: {e}")))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let req =
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(req.as_bytes())
        .map_err(|e| MediaError::ProcessFailed(format!("CDP HTTP write failed: {e}")))?;
    let _ = stream.flush();
    let (status_code, body_bytes) = read_http_response_body(&mut stream)?;
    if !(200..300).contains(&status_code) {
        return Err(MediaError::ProcessFailed(format!(
            "CDP HTTP {method} {path} returned status {status_code}"
        )));
    }
    let body = std::str::from_utf8(&body_bytes)
        .map_err(|e| MediaError::ParseError(format!("non-UTF8 CDP HTTP body: {e}")))?;
    serde_json::from_str(body)
        .map_err(|e| MediaError::ParseError(format!("invalid CDP JSON from {path}: {e}")))
}

fn extract_ws_path(ws_url: &str) -> Option<String> {
    let rest = ws_url
        .strip_prefix("ws://")
        .or_else(|| ws_url.strip_prefix("wss://"))?;
    let slash_idx = rest.find('/')?;
    Some(rest[slash_idx..].to_string())
}

fn discover_page_ws_path(port: u16) -> Result<String, MediaError> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(list) = cdp_http_json(port, "GET", "/json/list")
            && let Some(arr) = list.as_array()
        {
            for item in arr {
                if item.get("type").and_then(|t| t.as_str()) == Some("page")
                    && let Some(ws_url) = item.get("webSocketDebuggerUrl").and_then(|u| u.as_str())
                    && let Some(path) = extract_ws_path(ws_url)
                {
                    return Ok(path);
                }
            }
        }
        if let Ok(created) = cdp_http_json(port, "PUT", "/json/new?about:blank")
            && let Some(ws_url) = created.get("webSocketDebuggerUrl").and_then(|u| u.as_str())
            && let Some(path) = extract_ws_path(ws_url)
        {
            return Ok(path);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(MediaError::ProcessFailed(
        "could not discover CDP page target from /json/list".to_string(),
    ))
}

struct BundledFontFaces {
    sora: String,
    instrument_serif: String,
    inter: String,
    jetbrains_mono: String,
}

fn bundled_font_faces() -> &'static BundledFontFaces {
    static FACES: LazyLock<BundledFontFaces> = LazyLock::new(|| {
        let face = |family: &str, style: &str, weight: &str, bytes: &[u8]| {
            let b64 = BASE64_STANDARD.encode(bytes);
            format!(
                "@font-face {{\n  font-family: \"{family}\";\n  font-style: {style};\n  font-weight: {weight};\n  font-display: block;\n  src: url(\"data:font/woff2;base64,{b64}\") format(\"woff2\");\n}}"
            )
        };
        BundledFontFaces {
            sora: face("Sora", "normal", "100 800", SORA_WOFF2_BYTES),
            instrument_serif: format!(
                "{}\n{}",
                face(
                    "Instrument Serif",
                    "normal",
                    "400",
                    INSTRUMENT_SERIF_REGULAR_WOFF2_BYTES,
                ),
                face(
                    "Instrument Serif",
                    "italic",
                    "400",
                    INSTRUMENT_SERIF_ITALIC_WOFF2_BYTES,
                ),
            ),
            inter: face("Inter", "normal", "100 900", INTER_WOFF2_BYTES),
            jetbrains_mono: face(
                "JetBrains Mono",
                "normal",
                "100 800",
                JETBRAINS_MONO_WOFF2_BYTES,
            ),
        }
    });
    &FACES
}

#[derive(Default)]
struct BundledFontFlags {
    instrument_serif: bool,
    inter: bool,
    jetbrains_mono: bool,
}

const MAX_VAR_UNWRAP_DEPTH: usize = 8;

fn is_css_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

fn is_css_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

fn is_html_name_byte(b: u8) -> bool {
    is_css_ident_byte(b) || b == b':'
}

fn is_js_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$'
}

fn is_js_ident_byte(b: u8) -> bool {
    is_js_ident_start(b) || b.is_ascii_digit()
}

fn starts_with_ignore_ascii_case(bytes: &[u8], pos: usize, needle_lower: &[u8]) -> bool {
    if pos + needle_lower.len() > bytes.len() {
        return false;
    }
    bytes[pos..pos + needle_lower.len()].eq_ignore_ascii_case(needle_lower)
}

fn find_bytes(haystack: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || from + needle.len() > haystack.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|rel| from + rel)
}

fn skip_css_ws_and_comments(bytes: &[u8], mut i: usize) -> usize {
    let len = bytes.len();
    while i < len {
        if is_css_ws(bytes[i]) {
            i += 1;
        } else if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i = find_bytes(bytes, i + 2, b"*/").map_or(len, |end| end + 2);
        } else {
            break;
        }
    }
    i
}

fn strip_css_comments(raw: &str) -> std::borrow::Cow<'_, str> {
    if !raw.contains("/*") {
        return std::borrow::Cow::Borrowed(raw);
    }
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;
    let mut seg_start = 0;
    let mut quote: u8 = 0;
    while i < len {
        let b = bytes[i];
        if quote != 0 {
            if b == b'\\' && i + 1 < len {
                i += 2;
                continue;
            }
            if b == quote {
                quote = 0;
            }
            i += 1;
        } else if b == b'"' || b == b'\'' {
            quote = b;
            i += 1;
        } else if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            out.push_str(&raw[seg_start..i]);
            out.push(' ');
            i = find_bytes(bytes, i + 2, b"*/").map_or(len, |end| end + 2);
            seg_start = i;
        } else {
            i += 1;
        }
    }
    if seg_start < len {
        out.push_str(&raw[seg_start..]);
    }
    std::borrow::Cow::Owned(out)
}

fn strip_important(value: &str) -> &str {
    let trimmed = value.trim();
    let bytes = trimmed.as_bytes();
    const IMPORTANT: &[u8] = b"important";
    if bytes.len() < IMPORTANT.len()
        || !bytes[bytes.len() - IMPORTANT.len()..].eq_ignore_ascii_case(IMPORTANT)
    {
        return trimmed;
    }
    let mut idx = bytes.len() - IMPORTANT.len();
    while idx > 0 && is_css_ws(bytes[idx - 1]) {
        idx -= 1;
    }
    if idx > 0 && bytes[idx - 1] == b'!' {
        return trimmed[..idx - 1].trim();
    }
    trimmed
}

fn normalize_font_family_token(raw: &str) -> String {
    let mut s = raw.trim();
    if s.len() >= 2 {
        let b = s.as_bytes();
        if (b[0] == b'"' && b[b.len() - 1] == b'"') || (b[0] == b'\'' && b[b.len() - 1] == b'\'') {
            s = s[1..s.len() - 1].trim();
        }
    }
    if s.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(s.len());
    let mut in_space = false;
    for ch in s.chars() {
        if ch.is_ascii() && is_css_ws(ch as u8) {
            if !in_space && !out.is_empty() {
                out.push(' ');
                in_space = true;
            }
        } else {
            in_space = false;
            out.push(ch.to_ascii_lowercase());
        }
    }
    out
}

fn match_normalized_family(normalized: &str, flags: &mut BundledFontFlags) {
    match normalized {
        "instrument serif" | "serif" => flags.instrument_serif = true,
        "inter" => flags.inter = true,
        "jetbrains mono" | "jetbrains" | "monospace" => flags.jetbrains_mono = true,
        _ => {}
    }
}

fn find_top_level_comma(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth: usize = 0;
    let mut quote: u8 = 0;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if quote != 0 {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == quote {
                quote = 0;
            }
        } else if b == b'"' || b == b'\'' {
            quote = b;
        } else if b == b'(' {
            depth += 1;
        } else if b == b')' {
            depth = depth.saturating_sub(1);
        } else if b == b',' && depth == 0 {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn extract_font_families_from_list(raw_list: &str, flags: &mut BundledFontFlags, depth: usize) {
    if depth > MAX_VAR_UNWRAP_DEPTH {
        return;
    }
    let no_comments = strip_css_comments(raw_list);
    let cleaned = strip_important(no_comments.as_ref());
    if cleaned.is_empty() {
        return;
    }

    let process_item = |raw_item: &str, flags: &mut BundledFontFlags| {
        let item = raw_item.trim();
        if item.is_empty() {
            return;
        }
        let item_bytes = item.as_bytes();
        if starts_with_ignore_ascii_case(item_bytes, 0, b"var(")
            && item_bytes[item_bytes.len() - 1] == b')'
        {
            let inner = &item[4..item.len() - 1];
            if let Some(comma_idx) = find_top_level_comma(inner) {
                extract_font_families_from_list(&inner[comma_idx + 1..], flags, depth + 1);
            }
            return;
        }
        let normalized = normalize_font_family_token(item);
        if !normalized.is_empty() {
            match_normalized_family(&normalized, flags);
        }
    };

    let bytes = cleaned.as_bytes();
    let mut paren_depth: usize = 0;
    let mut quote: u8 = 0;
    let mut item_start = 0;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if quote != 0 {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == quote {
                quote = 0;
            }
        } else if b == b'"' || b == b'\'' {
            quote = b;
        } else if b == b'(' {
            paren_depth += 1;
        } else if b == b')' {
            paren_depth = paren_depth.saturating_sub(1);
        } else if b == b',' && paren_depth == 0 {
            process_item(&cleaned[item_start..i], flags);
            item_start = i + 1;
        }
        i += 1;
    }
    process_item(&cleaned[item_start..], flags);
}

fn find_top_level_slash(token: &str) -> Option<usize> {
    let bytes = token.as_bytes();
    let mut depth: usize = 0;
    let mut quote: u8 = 0;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if quote != 0 {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == quote {
                quote = 0;
            }
        } else if b == b'"' || b == b'\'' {
            quote = b;
        } else if b == b'(' {
            depth += 1;
        } else if b == b')' {
            depth = depth.saturating_sub(1);
        } else if b == b'/' && depth == 0 {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn is_css_font_size_token(token: &str, has_following_token: bool) -> bool {
    let slash_idx = find_top_level_slash(token);
    let size_part = match slash_idx {
        Some(idx) => token[..idx].trim(),
        None => token.trim(),
    };
    if size_part.is_empty() {
        return false;
    }
    let lower = size_part.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "xx-small"
            | "x-small"
            | "small"
            | "medium"
            | "large"
            | "x-large"
            | "xx-large"
            | "xxx-large"
            | "smaller"
            | "larger"
    ) {
        return true;
    }
    if lower.starts_with("calc(")
        || lower.starts_with("clamp(")
        || lower.starts_with("min(")
        || lower.starts_with("max(")
    {
        return true;
    }
    if lower.starts_with("var(") && (slash_idx.is_some() || has_following_token) {
        return true;
    }

    let bytes = lower.as_bytes();
    let mut i = 0;
    let mut has_digit = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        has_digit = true;
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            has_digit = true;
            i += 1;
        }
    }
    if !has_digit {
        return false;
    }
    if i < bytes.len() && (bytes[i] == b'%' || bytes[i].is_ascii_alphabetic()) {
        return true;
    }
    slash_idx.is_some()
}

fn extract_font_families_from_shorthand(raw_value: &str, flags: &mut BundledFontFlags) {
    let no_comments = strip_css_comments(raw_value);
    let cleaned = strip_important(no_comments.as_ref());
    if cleaned.is_empty() {
        return;
    }

    let bytes = cleaned.as_bytes();
    let len = bytes.len();
    let mut tokens: Vec<(usize, &str)> = Vec::new();
    let mut i = 0;
    while i < len {
        while i < len && is_css_ws(bytes[i]) {
            i += 1;
        }
        if i >= len {
            break;
        }
        let start = i;
        let mut depth: usize = 0;
        let mut quote: u8 = 0;
        while i < len {
            let b = bytes[i];
            if quote != 0 {
                if b == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if b == quote {
                    quote = 0;
                }
                i += 1;
            } else if b == b'"' || b == b'\'' {
                quote = b;
                i += 1;
            } else if b == b'(' {
                depth += 1;
                i += 1;
            } else if b == b')' {
                depth = depth.saturating_sub(1);
                i += 1;
            } else if depth == 0 && is_css_ws(b) {
                break;
            } else {
                i += 1;
            }
        }
        tokens.push((start, &cleaned[start..i]));
    }

    for (idx, &(_, tok)) in tokens.iter().enumerate() {
        if !is_css_font_size_token(tok, idx + 1 < tokens.len()) {
            continue;
        }
        let mut family_tok_idx = idx + 1;
        if let Some(slash_idx) = find_top_level_slash(tok) {
            if slash_idx == tok.len() - 1 {
                family_tok_idx = idx + 2;
            }
        } else if family_tok_idx < tokens.len() {
            let next_text = tokens[family_tok_idx].1;
            if next_text == "/" {
                family_tok_idx += 2;
            } else if next_text.starts_with('/') {
                family_tok_idx += 1;
            }
        }
        if family_tok_idx < tokens.len() {
            extract_font_families_from_list(&cleaned[tokens[family_tok_idx].0..], flags, 0);
        }
        return;
    }
}

fn scan_css_declarations(css: &str, flags: &mut BundledFontFlags) {
    let bytes = css.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut at_decl_start = true;

    while i < len {
        i = skip_css_ws_and_comments(bytes, i);
        if i >= len {
            break;
        }
        let b = bytes[i];
        if matches!(b, b';' | b'{' | b'}') {
            i += 1;
            at_decl_start = true;
            continue;
        }

        if at_decl_start && is_css_ident_byte(b) {
            let prop_start = i;
            while i < len && is_css_ident_byte(bytes[i]) {
                i += 1;
            }
            let prop_end = i;
            i = skip_css_ws_and_comments(bytes, i);
            if i < len && bytes[i] == b':' {
                i += 1;
                let prop_name = &css[prop_start..prop_end];
                let val_start = i;
                let mut quote: u8 = 0;
                let mut paren_depth: usize = 0;
                let mut stopped_at_open_brace = false;

                while i < len {
                    let ch = bytes[i];
                    if quote != 0 {
                        if ch == b'\\' && i + 1 < len {
                            i += 2;
                            continue;
                        }
                        if ch == quote {
                            quote = 0;
                        }
                        i += 1;
                    } else if ch == b'"' || ch == b'\'' {
                        quote = ch;
                        i += 1;
                    } else if ch == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                        i = find_bytes(bytes, i + 2, b"*/").map_or(len, |end| end + 2);
                    } else if ch == b'(' {
                        paren_depth += 1;
                        i += 1;
                    } else if ch == b')' {
                        paren_depth = paren_depth.saturating_sub(1);
                        i += 1;
                    } else if paren_depth == 0 && matches!(ch, b';' | b'}' | b'{') {
                        if ch == b'{' {
                            stopped_at_open_brace = true;
                        }
                        break;
                    } else {
                        i += 1;
                    }
                }

                if !stopped_at_open_brace {
                    if prop_name.eq_ignore_ascii_case("font-family") {
                        extract_font_families_from_list(&css[val_start..i], flags, 0);
                    } else if prop_name.eq_ignore_ascii_case("font") {
                        extract_font_families_from_shorthand(&css[val_start..i], flags);
                    }
                }

                if i < len {
                    i += 1;
                }
                at_decl_start = true;
                continue;
            }
            at_decl_start = false;
            continue;
        }

        if b == b'"' || b == b'\'' {
            let quote = b;
            i += 1;
            while i < len {
                let ch = bytes[i];
                if ch == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                i += 1;
                if ch == quote {
                    break;
                }
            }
        } else {
            i += 1;
        }
        at_decl_start = false;
    }
}

fn unescape_html_quotes(raw: &str) -> std::borrow::Cow<'_, str> {
    if !raw.contains('&') {
        return std::borrow::Cow::Borrowed(raw);
    }
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;
    let mut seg_start = 0;
    while i < len {
        if bytes[i] == b'&' {
            if starts_with_ignore_ascii_case(bytes, i, b"&quot;") {
                out.push_str(&raw[seg_start..i]);
                out.push('"');
                i += 6;
                seg_start = i;
                continue;
            }
            if starts_with_ignore_ascii_case(bytes, i, b"&#39;") {
                out.push_str(&raw[seg_start..i]);
                out.push('\'');
                i += 5;
                seg_start = i;
                continue;
            }
            if starts_with_ignore_ascii_case(bytes, i, b"&apos;") {
                out.push_str(&raw[seg_start..i]);
                out.push('\'');
                i += 6;
                seg_start = i;
                continue;
            }
        }
        i += 1;
    }
    if seg_start == 0 {
        return std::borrow::Cow::Borrowed(raw);
    }
    out.push_str(&raw[seg_start..]);
    std::borrow::Cow::Owned(out)
}

fn skip_js_ws_and_comments(bytes: &[u8], mut i: usize) -> usize {
    let len = bytes.len();
    while i < len {
        let b = bytes[i];
        if is_css_ws(b) {
            i += 1;
        } else if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i = find_bytes(bytes, i + 2, b"\n").map_or(len, |nl| nl + 1);
        } else if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i = find_bytes(bytes, i + 2, b"*/").map_or(len, |end| end + 2);
        } else {
            break;
        }
    }
    i
}

fn read_js_string_literal(js: &str, pos: usize) -> Option<(String, usize)> {
    let bytes = js.as_bytes();
    let len = bytes.len();
    if pos >= len {
        return None;
    }
    let quote = bytes[pos];
    if !matches!(quote, b'"' | b'\'' | b'`') {
        return None;
    }

    let mut i = pos + 1;
    let mut out = String::new();
    let mut seg_start = i;
    while i < len {
        let b = bytes[i];
        if b == b'\\' && i + 1 < len {
            out.push_str(&js[seg_start..i]);
            let esc = bytes[i + 1];
            if matches!(esc, b'"' | b'\'' | b'`' | b'\\') {
                out.push(esc as char);
            } else {
                out.push_str(&js[i..i + 2]);
            }
            i += 2;
            seg_start = i;
            continue;
        }
        if b == quote {
            out.push_str(&js[seg_start..i]);
            return Some((out, i + 1));
        }
        i += 1;
    }
    out.push_str(&js[seg_start..len]);
    Some((out, len))
}

fn scan_script_font_assignments(js: &str, flags: &mut BundledFontFlags) {
    let bytes = js.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        i = skip_js_ws_and_comments(bytes, i);
        if i >= len {
            break;
        }

        let b = bytes[i];
        if matches!(b, b'"' | b'\'' | b'`') {
            if let Some((lit, next)) = read_js_string_literal(js, i) {
                i = next;
                if lit == "fontFamily" {
                    let mut j = skip_js_ws_and_comments(bytes, i);
                    let mut expect_assign = false;
                    if j < len && bytes[j] == b']' {
                        j = skip_js_ws_and_comments(bytes, j + 1);
                        expect_assign = true;
                    }
                    if j < len
                        && ((bytes[j] == b'=' && (j + 1 >= len || bytes[j + 1] != b'='))
                            || (!expect_assign && bytes[j] == b':'))
                    {
                        j = skip_js_ws_and_comments(bytes, j + 1);
                        if let Some((rhs, rhs_next)) = read_js_string_literal(js, j) {
                            extract_font_families_from_list(&rhs, flags, 0);
                            i = rhs_next;
                        }
                    }
                }
            } else {
                i += 1;
            }
            continue;
        }

        if is_js_ident_start(b) {
            let start = i;
            i += 1;
            while i < len && is_js_ident_byte(bytes[i]) {
                i += 1;
            }
            if &js[start..i] == "fontFamily" {
                let mut j = skip_js_ws_and_comments(bytes, i);
                if j < len
                    && ((bytes[j] == b'=' && (j + 1 >= len || bytes[j + 1] != b'='))
                        || bytes[j] == b':')
                {
                    j = skip_js_ws_and_comments(bytes, j + 1);
                    if let Some((rhs, rhs_next)) = read_js_string_literal(js, j) {
                        extract_font_families_from_list(&rhs, flags, 0);
                        i = rhs_next;
                    }
                }
            }
            continue;
        }

        i += 1;
    }
}

fn find_closing_tag(html: &str, pos: usize, close_prefix_lower: &[u8]) -> (usize, usize) {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = pos;
    while i < len {
        let Some(lt) = find_bytes(bytes, i, b"<") else {
            return (len, len);
        };
        if starts_with_ignore_ascii_case(bytes, lt, close_prefix_lower) {
            let after_name = lt + close_prefix_lower.len();
            if after_name >= len || bytes[after_name] == b'>' || is_css_ws(bytes[after_name]) {
                let after_tag = find_bytes(bytes, after_name, b">").map_or(len, |gt| gt + 1);
                return (lt, after_tag);
            }
        }
        i = lt + 1;
    }
    (len, len)
}

fn scan_html_for_font_declarations(html: &str, flags: &mut BundledFontFlags) {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        let Some(lt) = find_bytes(bytes, i, b"<") else {
            break;
        };
        i = lt + 1;
        if i >= len {
            break;
        }

        if starts_with_ignore_ascii_case(bytes, i, b"!--") {
            i = find_bytes(bytes, i + 3, b"-->").map_or(len, |end| end + 3);
            continue;
        }

        if bytes[i] == b'/' || bytes[i] == b'!' {
            i = find_bytes(bytes, i + 1, b">").map_or(len, |gt| gt + 1);
            continue;
        }

        if !bytes[i].is_ascii_alphabetic() {
            continue;
        }

        let tag_start = i;
        while i < len && is_html_name_byte(bytes[i]) {
            i += 1;
        }
        let tag_name = &html[tag_start..i];

        while i < len {
            while i < len && is_css_ws(bytes[i]) {
                i += 1;
            }
            if i >= len {
                break;
            }
            let b = bytes[i];
            if b == b'>' {
                i += 1;
                break;
            }
            if b == b'/' {
                i += 1;
                continue;
            }
            if !is_html_name_byte(b) {
                i += 1;
                continue;
            }

            let attr_start = i;
            while i < len && is_html_name_byte(bytes[i]) {
                i += 1;
            }
            let attr_name = &html[attr_start..i];

            while i < len && is_css_ws(bytes[i]) {
                i += 1;
            }
            let mut attr_val: Option<&str> = None;
            if i < len && bytes[i] == b'=' {
                i += 1;
                while i < len && is_css_ws(bytes[i]) {
                    i += 1;
                }
                if i < len {
                    let q = bytes[i];
                    if q == b'"' || q == b'\'' {
                        i += 1;
                        let val_start = i;
                        if let Some(end_q) = find_bytes(bytes, i, &[q]) {
                            attr_val = Some(&html[val_start..end_q]);
                            i = end_q + 1;
                        } else {
                            attr_val = Some(&html[val_start..len]);
                            i = len;
                        }
                    } else {
                        let val_start = i;
                        while i < len && !is_css_ws(bytes[i]) && bytes[i] != b'>' {
                            i += 1;
                        }
                        attr_val = Some(&html[val_start..i]);
                    }
                }
            }

            if attr_name.eq_ignore_ascii_case("style")
                && let Some(val) = attr_val
                && !val.is_empty()
            {
                let unescaped = unescape_html_quotes(val);
                scan_css_declarations(unescaped.as_ref(), flags);
            }
        }

        if tag_name.eq_ignore_ascii_case("style") {
            let (content_end, after_tag) = find_closing_tag(html, i, b"</style");
            scan_css_declarations(&html[i..content_end], flags);
            i = after_tag;
        } else if tag_name.eq_ignore_ascii_case("script") {
            let (content_end, after_tag) = find_closing_tag(html, i, b"</script");
            scan_script_font_assignments(&html[i..content_end], flags);
            i = after_tag;
        }
    }
}

fn select_bundled_font_flags(body_html: &str, brand_tokens: &BrandTokens) -> BundledFontFlags {
    let mut flags = BundledFontFlags::default();
    scan_html_for_font_declarations(body_html, &mut flags);
    extract_font_families_from_list(&brand_tokens.font_display, &mut flags, 0);
    extract_font_families_from_list(&brand_tokens.font_body, &mut flags, 0);
    flags
}

#[cfg(test)]
fn select_bundled_font_ids(body_html: &str, brand_tokens: &BrandTokens) -> Vec<&'static str> {
    let flags = select_bundled_font_flags(body_html, brand_tokens);
    let mut ids = vec!["sora"];
    if flags.instrument_serif {
        ids.push("instrument-serif-normal");
        ids.push("instrument-serif-italic");
    }
    if flags.inter {
        ids.push("inter");
    }
    if flags.jetbrains_mono {
        ids.push("jetbrains-mono");
    }
    ids
}

fn bundled_fonts_css_for(body_html: &str, brand_tokens: &BrandTokens) -> String {
    let faces = bundled_font_faces();
    let flags = select_bundled_font_flags(body_html, brand_tokens);

    let mut blocks: Vec<&str> = vec![faces.sora.as_str()];
    if flags.instrument_serif {
        blocks.push(faces.instrument_serif.as_str());
    }
    if flags.inter {
        blocks.push(faces.inter.as_str());
    }
    if flags.jetbrains_mono {
        blocks.push(faces.jetbrains_mono.as_str());
    }
    blocks.join("\n")
}

fn escape_closing_script_tags(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    let needle = "</script";
    if !lower.contains(needle) {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len() + 16);
    let mut last = 0;
    for (idx, _) in lower.match_indices(needle) {
        out.push_str(&raw[last..idx]);
        out.push_str("<\\/");
        out.push_str(&raw[idx + 2..idx + needle.len()]);
        last = idx + needle.len();
    }
    out.push_str(&raw[last..]);
    out
}

fn safe_gsap_script() -> &'static str {
    static SAFE: LazyLock<String> = LazyLock::new(|| escape_closing_script_tags(GSAP_MIN_JS));
    SAFE.as_str()
}

fn safe_harness_pre_body_script() -> &'static str {
    static SAFE: LazyLock<String> =
        LazyLock::new(|| escape_closing_script_tags(GFX_HARNESS_PRE_BODY_JS.trim_end()));
    SAFE.as_str()
}

fn safe_harness_seek_runtime_script() -> &'static str {
    static SAFE: LazyLock<String> =
        LazyLock::new(|| escape_closing_script_tags(GFX_HARNESS_SEEK_RUNTIME_JS.trim_end()));
    SAFE.as_str()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GfxHarnessConfig {
    duration: f64,
    initial_time: f64,
    enable_post_message_bridge: bool,
    preserve_last_seek_on_reload: bool,
    fallback_to_initial_on_non_finite: bool,
}

fn escape_html(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn sanitize_css_val(raw: &str) -> String {
    let mut out: String = raw
        .chars()
        .filter(|c| {
            !matches!(
                c,
                ';' | '{' | '}' | '<' | '>' | '\\' | '\n' | '\r' | '"' | '\''
            )
        })
        .collect();
    loop {
        let next = out.replace("/*", "").replace("*/", "");
        if next == out {
            break;
        }
        out = next;
    }
    out.trim().to_string()
}

/// Computes the CSS design viewport and device pixel ratio for `ClipKind::Gfx` overlays
/// so Chromium renders in the exact same logical coordinate space as `WebGLProgramStage.tsx`
/// while producing crisp full-resolution RGBA PNGs at `canvas_w x canvas_h`.
pub fn gfx_design_viewport(canvas_w: u32, canvas_h: u32) -> (u32, u32, f64) {
    let aspect = canvas_w as f64 / canvas_h.max(1) as f64;
    let design_w = if aspect < 0.85 {
        540
    } else if aspect > 1.2 {
        960
    } else {
        720
    };
    if canvas_w <= design_w {
        return (canvas_w, canvas_h, 1.0);
    }
    let dpr = canvas_w as f64 / design_w as f64;
    let design_h = ((canvas_h as f64 / dpr).round() as u32).max(2);
    (design_w, design_h, dpr)
}

fn is_valid_font_mime(mime: &str) -> bool {
    !mime.is_empty()
        && mime.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'/' | b'+' | b'.' | b'-')
        })
}

fn is_valid_base64_chars(b64: &str) -> bool {
    !b64.trim().is_empty()
        && b64.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=') || b.is_ascii_whitespace()
        })
}

fn build_brand_fonts_css(fonts: &[BrandFontData]) -> String {
    let mut css = String::new();
    for f in fonts {
        let fam = sanitize_css_val(&f.family).replace('"', "");
        let mime = f.mime.trim();
        if fam.is_empty() || !is_valid_font_mime(mime) || !is_valid_base64_chars(&f.data_base64) {
            continue;
        }
        let clean_b64: String = f
            .data_base64
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect();
        if clean_b64.is_empty() {
            continue;
        }
        let fmt = if mime.contains("woff2") {
            "woff2"
        } else if mime.contains("woff") {
            "woff"
        } else if mime.contains("otf") || mime.contains("opentype") {
            "opentype"
        } else {
            "truetype"
        };
        css.push_str(&format!(
            "@font-face {{\n  font-family: \"{fam}\";\n  font-display: block;\n  src: url(\"data:{mime};base64,{clean_b64}\") format(\"{fmt}\");\n}}\n"
        ));
    }
    css
}

fn should_use_chrome_no_sandbox() -> bool {
    if let Ok(val) = std::env::var("SOLARIS_CHROME_NO_SANDBOX") {
        let lower = val.trim().to_ascii_lowercase();
        if !lower.is_empty() {
            return matches!(lower.as_str(), "1" | "true" | "yes");
        }
    }
    #[cfg(target_os = "linux")]
    {
        if Path::new("/.dockerenv").exists() || Path::new("/run/.containerenv").exists() {
            return true;
        }
    }
    false
}

/// Maximum safe `data:text/html` URI byte length for single-shot CLI arguments
/// (safely below Linux `MAX_ARG_STRLEN` = 128 KiB and Windows `CreateProcess` 32 KiB limit).
const MAX_CLI_DATA_URI_BYTES: usize = if cfg!(windows) { 28_000 } else { 100_000 };

/// Single-shot CLI screenshot fallback (opaque `data:` URI, isolated `--user-data-dir`, proxy block, and RAII `ChildGuard`).
/// Fails closed if the HTML exceeds `MAX_CLI_DATA_URI_BYTES` rather than falling back to `file:///`.
fn run_chromium_screenshot(
    chrome: &Path,
    html: &str,
    png_path: &Path,
    width: u32,
    height: u32,
    dpr: f64,
    temp_dir: &Path,
) -> Result<(), MediaError> {
    let b64 = BASE64_STANDARD.encode(html.as_bytes());
    let data_url = format!("data:text/html;charset=utf-8;base64,{b64}");
    if data_url.len() > MAX_CLI_DATA_URI_BYTES {
        return Err(MediaError::ProcessFailed(format!(
            "overlay HTML data: URI ({} bytes) exceeds safe CLI argument limit ({} bytes) and CDP is unavailable; refusing file:// fallback",
            data_url.len(),
            MAX_CLI_DATA_URI_BYTES
        )));
    }
    let profile_path = temp_dir.join(format!("chrome-cli-profile-{}", Uuid::new_v4()));
    fs::create_dir_all(&profile_path)?;
    let _profile_guard = TempDirGuard(profile_path.clone());

    let user_data_arg = format!("--user-data-dir={}", profile_path.to_string_lossy());
    let screenshot_arg = format!("--screenshot={}", png_path.to_string_lossy());
    let size_arg = format!("--window-size={width},{height}");
    let dpr_arg = ((dpr - 1.0).abs() > 0.001).then(|| format!("--force-device-scale-factor={dpr}"));

    let mut cmd = Command::new(chrome);
    cmd.args([
        "--headless=new",
        &user_data_arg,
        "--disable-gpu",
        "--disable-dev-shm-usage",
        "--hide-scrollbars",
        "--no-first-run",
        "--no-default-browser-check",
        "--default-background-color=00000000",
        "--proxy-server=http://127.0.0.1:1",
        "--proxy-bypass-list=<-loopback>",
        "--host-resolver-rules=MAP * ~NOTFOUND",
        &size_arg,
        &screenshot_arg,
    ]);
    if let Some(arg) = dpr_arg.as_deref() {
        cmd.arg(arg);
    }
    if should_use_chrome_no_sandbox() {
        cmd.arg("--no-sandbox");
    }
    cmd.arg(&data_url);
    cmd.stdout(Stdio::null());
    cmd.stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| {
        MediaError::ProcessFailed(format!(
            "failed to spawn headless Chromium '{}': {e}",
            chrome.display()
        ))
    })?;

    let stderr_handle = child.stderr.take().map(|mut err_pipe| {
        std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = err_pipe.read_to_string(&mut buf);
            buf
        })
    });
    let mut guard = ChildGuard::new(child);

    let start = Instant::now();
    let status = loop {
        let Some(c) = guard.as_mut() else {
            break None;
        };
        match c.try_wait() {
            Ok(Some(st)) => {
                guard.mark_reaped();
                break Some(st);
            }
            Ok(None) => {
                if start.elapsed() >= CHROMIUM_CAPTURE_TIMEOUT {
                    guard.kill_and_wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(err) => {
                guard.kill_and_wait();
                return Err(MediaError::ProcessFailed(format!(
                    "error waiting for headless Chromium: {err}"
                )));
            }
        }
    };

    let stderr_text = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    let Some(exit_status) = status else {
        return Err(MediaError::ProcessFailed(format!(
            "headless Chromium timed out after {}s rendering overlay: {}",
            CHROMIUM_CAPTURE_TIMEOUT.as_secs(),
            stderr_text.trim()
        )));
    };

    if !exit_status.success() {
        return Err(MediaError::ProcessFailed(format!(
            "headless Chromium exited {:?} rendering overlay: {}",
            exit_status.code(),
            stderr_text.trim()
        )));
    }

    let ok = png_path
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() > 0);
    if !ok {
        return Err(MediaError::ProcessFailed(format!(
            "headless Chromium exited 0 but did not produce a non-empty PNG at '{}': {}",
            png_path.display(),
            stderr_text.trim()
        )));
    }
    Ok(())
}

pub fn merge_json_props(
    defaults: &serde_json::Value,
    overrides: &serde_json::Value,
) -> serde_json::Value {
    match (defaults, overrides) {
        (serde_json::Value::Object(def_map), serde_json::Value::Object(ov_map)) => {
            let mut merged = def_map.clone();
            for (k, v) in ov_map {
                let next = match merged.get(k) {
                    Some(existing) if existing.is_object() && v.is_object() => {
                        merge_json_props(existing, v)
                    }
                    _ => v.clone(),
                };
                merged.insert(k.clone(), next);
            }
            serde_json::Value::Object(merged)
        }
        (_, serde_json::Value::Null) => defaults.clone(),
        (_, ov) => ov.clone(),
    }
}

fn resolve_prop_value<'a>(
    props: &'a serde_json::Value,
    key: &str,
) -> Option<&'a serde_json::Value> {
    if let Some(v) = props.get(key) {
        return Some(v);
    }
    if !key.contains('.') {
        return None;
    }
    let mut cur = props;
    for part in key.split('.') {
        cur = cur.get(part)?;
    }
    Some(cur)
}

fn is_valid_prop_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PropInterpolationOptions {
    pub escape_html: bool,
    pub skip_invalid_span: bool,
}

pub fn interpolate_props(
    html_source: &str,
    props: &serde_json::Value,
    options: PropInterpolationOptions,
) -> String {
    let mut out = String::with_capacity(html_source.len());
    let mut rest = html_source;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        if let Some(end) = after.find("}}") {
            let key = after[..end].trim();
            if is_valid_prop_key(key) {
                let resolved = resolve_prop_value(props, key);
                match resolved {
                    Some(serde_json::Value::String(s)) => {
                        if options.escape_html {
                            out.push_str(&escape_html(s));
                        } else {
                            out.push_str(s);
                        }
                    }
                    Some(serde_json::Value::Number(n)) => {
                        let s = n.to_string();
                        if options.escape_html {
                            out.push_str(&escape_html(&s));
                        } else {
                            out.push_str(&s);
                        }
                    }
                    Some(serde_json::Value::Bool(b)) => {
                        let s = b.to_string();
                        if options.escape_html {
                            out.push_str(&escape_html(&s));
                        } else {
                            out.push_str(&s);
                        }
                    }
                    None | Some(serde_json::Value::Null) => {
                        if options.skip_invalid_span {
                            // QA unresolved-token mode: preserve unresolved `{{key}}` placeholders.
                            out.push_str("{{");
                            out.push_str(&after[..end]);
                            out.push_str("}}");
                        }
                        // Render mode (`!options.skip_invalid_span`): replace missing/null props
                        // with `""` to match browser `packages/gfx-runtime` `interpolateProps`.
                    }
                    Some(_) => {
                        out.push_str("{{");
                        out.push_str(&after[..end]);
                        out.push_str("}}");
                    }
                }
                rest = &after[end + 2..];
            } else if options.skip_invalid_span {
                out.push_str("{{");
                out.push_str(&after[..end]);
                out.push_str("}}");
                rest = &after[end + 2..];
            } else {
                // Preserve JS object literals like `{{a: 1}}` untouched
                out.push_str("{{");
                rest = after;
            }
        } else {
            out.push_str("{{");
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn has_dynamic_gfx_animation(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    lower.contains("<script")
        || lower.contains("@keyframes")
        || lower.contains("animation:")
        || lower.contains("animation-name")
        || lower.contains("gsap.")
        || lower.contains("__solarisonseek")
        || lower.contains("__timelines")
}

pub fn build_overlay_html(
    body_html: &str,
    brand_tokens: &BrandTokens,
    brand_fonts: &[BrandFontData],
    duration_sec: f64,
    seek_sec: f64,
) -> String {
    let finite_duration = if duration_sec.is_finite() && duration_sec > 0.0 {
        duration_sec
    } else {
        3.0
    };
    let safe_duration = finite_duration.max(0.1);
    let safe_seek = if seek_sec.is_finite() {
        seek_sec.clamp(0.0, safe_duration)
    } else {
        0.0
    };
    let bg = sanitize_css_val(&brand_tokens.bg);
    let surface = sanitize_css_val(&brand_tokens.surface);
    let ink = sanitize_css_val(&brand_tokens.ink);
    let accent = sanitize_css_val(&brand_tokens.accent);
    let accent2 = sanitize_css_val(&brand_tokens.accent_secondary);
    let font_display = sanitize_css_val(&brand_tokens.font_display).replace('"', "");
    let font_body = sanitize_css_val(&brand_tokens.font_body).replace('"', "");
    let bundled_fonts = bundled_fonts_css_for(body_html, brand_tokens);
    let custom_fonts_css = build_brand_fonts_css(brand_fonts);
    let gsap_js = safe_gsap_script();
    let csp = GFX_HARNESS_CSP.trim();
    let reset_css = GFX_HARNESS_RESET_CSS.trim_end();
    let pre_body_js = safe_harness_pre_body_script();
    let seek_runtime_js = safe_harness_seek_runtime_script();
    let harness_config = GfxHarnessConfig {
        duration: safe_duration,
        initial_time: safe_seek,
        enable_post_message_bridge: false,
        preserve_last_seek_on_reload: false,
        fallback_to_initial_on_non_finite: true,
    };
    let config_json = escape_closing_script_tags(
        &serde_json::to_string(&harness_config)
            .expect("GfxHarnessConfig serialization is infallible"),
    );

    format!(
        r#"<!doctype html>
<html>
<head>
<meta charset="utf-8" />
<meta name="color-scheme" content="dark" />
<meta http-equiv="Content-Security-Policy" content="{csp}" />
<style>
{bundled_fonts}
{custom_fonts_css}
:root {{
  color-scheme: dark;
  --brand-bg: {bg};
  --brand-surface: {surface};
  --brand-ink: {ink};
  --brand-accent: {accent};
  --brand-accent-secondary: {accent2};
  --brand-font-display: "{font_display}", "Sora", sans-serif;
  --brand-font-body: "{font_body}", "Sora", sans-serif;
}}
{reset_css}
</style>
<script>{gsap_js}</script>
<script>
{pre_body_js}
</script>
</head>
<body>
{body_html}
<script>
window.__solarisHarnessConfig = {config_json};
{seek_runtime_js}
</script>
</body>
</html>"#
    )
}

fn caption_word_styles(preset: CaptionPreset, highlight: &str) -> (String, String, String) {
    match preset {
        CaptionPreset::NeonGlow => (
            format!("color:{highlight};text-shadow:0 0 18px {highlight};transform:scale(1.06);"),
            "color:var(--brand-ink,#F7F5EF);opacity:0.9;".to_string(),
            "color:var(--brand-ink,#F7F5EF);opacity:0.9;".to_string(),
        ),
        CaptionPreset::Karaoke => (
            format!("color:#080404;background:{highlight};padding:2px 10px;border-radius:8px;"),
            format!("color:{highlight};"),
            "color:var(--brand-ink,#F7F5EF);opacity:0.65;".to_string(),
        ),
        CaptionPreset::MonoCaps => (
            format!("color:{highlight};border-bottom:3px solid {highlight};"),
            "color:var(--brand-ink,#F7F5EF);opacity:0.88;".to_string(),
            "color:var(--brand-ink,#F7F5EF);opacity:0.88;".to_string(),
        ),
        CaptionPreset::Minimal => (
            format!("color:{highlight};"),
            "color:var(--brand-ink,#F7F5EF);opacity:0.92;".to_string(),
            "color:var(--brand-ink,#F7F5EF);opacity:0.92;".to_string(),
        ),
        CaptionPreset::EditorialSerif => (
            format!("color:{highlight};font-style:italic;"),
            "color:#F4F1EA;opacity:0.96;".to_string(),
            "color:rgba(244,241,234,0.72);".to_string(),
        ),
    }
}

pub fn build_caption_overlay_html(
    clip: &Clip,
    caption: &CaptionBlock,
    active_word_idx: Option<usize>,
    canvas_width: u32,
    canvas_height: u32,
) -> String {
    let sanitized_font = sanitize_css_val(&caption.font_family).replace(['"', '\''], "");
    let font_stack = if caption.preset == CaptionPreset::EditorialSerif {
        if sanitized_font.is_empty() || sanitized_font.eq_ignore_ascii_case("sora") {
            "'Instrument Serif', Georgia, serif".to_string()
        } else {
            format!("'{sanitized_font}', 'Instrument Serif', Georgia, serif")
        }
    } else {
        let font_fam = if sanitized_font.is_empty() {
            "Sora".to_string()
        } else {
            sanitized_font
        };
        format!("'{font_fam}',var(--brand-font-display),'Sora',sans-serif")
    };
    let highlight = sanitize_css_val(&caption.highlight_color);
    let highlight = if highlight.is_empty() {
        "#F7B733".to_string()
    } else {
        highlight
    };

    let is_portrait = canvas_height > canvas_width;
    let base_font_px = if is_portrait {
        (canvas_width as f64 * 0.052).round() as u32
    } else {
        (canvas_height as f64 * 0.054).round() as u32
    }
    .clamp(28, 74);

    // Match Studio UI (`WebGLProgramStage.tsx`) normalized coordinate mapping:
    // y in [-0.35, max_y] -> 50% + y * 78% (portrait max_y=0.32 keeps bottom 22% clear; landscape max_y=0.42 reaches lower-third up to 84%).
    let raw_y = if clip.transform.y.is_finite() {
        clip.transform.y
    } else {
        0.0
    };
    let raw_x = if clip.transform.x.is_finite() {
        clip.transform.x
    } else {
        0.0
    };
    let max_y = if is_portrait { 0.32 } else { 0.42 };
    let clamped_y = raw_y.clamp(-0.35, max_y);
    let max_top = if is_portrait { 76.0 } else { 84.0 };
    let top_pct = (50.0 + clamped_y * 78.0).clamp(12.0, max_top);
    let left_pct = (50.0 + raw_x.clamp(-0.30, 0.30) * 100.0).clamp(14.0, 86.0);
    let scale = if clip.transform.scale.is_finite() {
        clip.transform.scale.clamp(0.4, 2.5)
    } else {
        1.0
    };
    let rotation_deg = if clip.transform.rotation_deg.is_finite() {
        clip.transform.rotation_deg.clamp(-360.0, 360.0)
    } else {
        0.0
    };
    let opacity = if clip.transform.opacity.is_finite() {
        clip.transform.opacity.clamp(0.0, 1.0)
    } else {
        1.0
    };

    let (container_style, word_transform) = match caption.preset {
        CaptionPreset::NeonGlow => (
            "display:inline-flex;flex-wrap:wrap;justify-content:center;gap:0.28em;padding:16px 30px;border-radius:20px;background:rgba(8,4,4,0.82);border:1.5px solid rgba(247,245,239,0.15);box-shadow:0 12px 34px rgba(0,0,0,0.72);font-weight:800;letter-spacing:0.02em;text-transform:uppercase;".to_string(),
            "uppercase",
        ),
        CaptionPreset::MonoCaps => (
            "display:inline-flex;flex-wrap:wrap;justify-content:center;gap:0.26em;padding:14px 26px;border-radius:10px;background:rgba(8,4,4,0.92);border:1px solid rgba(247,245,239,0.22);box-shadow:0 10px 28px rgba(0,0,0,0.68);font-weight:800;letter-spacing:0.12em;text-transform:uppercase;".to_string(),
            "uppercase",
        ),
        CaptionPreset::Karaoke => (
            "display:inline-flex;flex-wrap:wrap;align-items:center;justify-content:center;gap:0.26em;padding:12px 26px;border-radius:999px;background:rgba(26,14,14,0.88);border:1px solid rgba(247,183,51,0.35);box-shadow:0 10px 30px rgba(0,0,0,0.68);font-weight:800;letter-spacing:0.01em;line-height:1.18;".to_string(),
            "none",
        ),
        CaptionPreset::Minimal => (
            "display:inline-flex;flex-wrap:wrap;justify-content:center;gap:0.26em;padding:9px 20px;border-radius:14px;background:rgba(8,4,4,0.62);font-weight:600;letter-spacing:0.01em;line-height:1.18;text-shadow:0 2px 12px rgba(0,0,0,0.85);".to_string(),
            "none",
        ),
        CaptionPreset::EditorialSerif => (
            "display:inline-flex;flex-wrap:wrap;align-items:baseline;justify-content:center;gap:0.26em;padding:8px 18px;border-radius:14px;background:rgba(16,15,14,0.84);border:1px solid rgba(244,241,234,0.16);box-shadow:0 8px 24px rgba(0,0,0,0.45);font-weight:400;letter-spacing:-0.015em;line-height:1.15;".to_string(),
            "none",
        ),
    };

    let (active_css, spoken_css, idle_css) = caption_word_styles(caption.preset, &highlight);
    let words_html = if caption.words.is_empty() {
        let empty_color = if caption.preset == CaptionPreset::EditorialSerif {
            "#F4F1EA"
        } else {
            "var(--brand-ink,#F7F5EF)"
        };
        format!(
            "<span style=\"color:{empty_color};\">{}</span>",
            escape_html(&clip.label)
        )
    } else {
        caption
            .words
            .iter()
            .enumerate()
            .map(|(i, w)| {
                let is_active = active_word_idx == Some(i);
                let is_spoken = active_word_idx.is_some_and(|act| i < act);
                let span_style = if is_active {
                    &active_css
                } else if is_spoken {
                    &spoken_css
                } else {
                    &idle_css
                };
                format!(
                    "<span data-word-idx=\"{i}\" style=\"display:inline-block;{span_style}\">{}</span>",
                    escape_html(&w.text)
                )
            })
            .collect::<Vec<_>>()
            .join("")
    };

    let active_json = serde_json::to_string(&active_css).unwrap_or_else(|_| "\"\"".to_string());
    let spoken_json = serde_json::to_string(&spoken_css).unwrap_or_else(|_| "\"\"".to_string());
    let idle_json = serde_json::to_string(&idle_css).unwrap_or_else(|_| "\"\"".to_string());

    format!(
        "<div style=\"position:fixed;top:{top_pct:.2}%;left:{left_pct:.2}%;transform:translate(-50%,-50%) scale({scale:.3}) rotate({rotation_deg:.2}deg);opacity:{opacity:.3};width:86%;text-align:center;text-wrap:balance;font-family:{font_stack};font-size:{base_font_px}px;line-height:1.15;text-transform:{word_transform};\"><div style=\"{container_style}\">{words_html}</div></div><script>(function(){{const A={active_json},S={spoken_json},I={idle_json};window.__solarisSetCaptionWord=function(idx){{const spans=document.querySelectorAll('[data-word-idx]');for(const el of spans){{const i=Number(el.getAttribute('data-word-idx'));el.setAttribute('style','display:inline-block;'+(i===idx?A:(idx!==null&&i<idx?S:I)));}}void document.body.offsetHeight;}};}})();</script>"
    )
}

fn resolve_gfx_body_html(clip: &Clip, assets: &[SavedCodeAsset]) -> Option<String> {
    let ClipKind::Gfx { gfx } = &clip.payload else {
        return None;
    };
    let saved = gfx
        .asset_id
        .as_deref()
        .and_then(|aid| assets.iter().find(|a| a.id == aid));
    let raw_html = gfx
        .inline_html
        .as_deref()
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| saved.map(|a| a.html_source.as_str()));
    let merged_props = match saved {
        Some(a) => merge_json_props(&a.default_props, &gfx.props),
        None => gfx.props.clone(),
    };
    let template = match raw_html {
        Some(src) => src.to_string(),
        None => format!(
            "<div style=\"padding:16px 24px;border-radius:16px;background:rgba(8,4,4,0.88);border:1px solid var(--brand-accent);font-weight:600;font-size:28px;\">{}</div>",
            escape_html(&clip.label)
        ),
    };
    let body = interpolate_props(
        &template,
        &merged_props,
        PropInterpolationOptions {
            escape_html: true,
            skip_invalid_span: false,
        },
    );

    let tx = if clip.transform.x.is_finite() {
        clip.transform.x
    } else {
        0.0
    };
    let ty = if clip.transform.y.is_finite() {
        clip.transform.y
    } else {
        0.0
    };
    let sc = if clip.transform.scale.is_finite() {
        clip.transform.scale.clamp(0.05, 10.0)
    } else {
        1.0
    };
    let rot = if clip.transform.rotation_deg.is_finite() {
        clip.transform.rotation_deg
    } else {
        0.0
    };
    let op = if clip.transform.opacity.is_finite() {
        clip.transform.opacity.clamp(0.0, 1.0)
    } else {
        1.0
    };
    if tx.abs() > 1e-4
        || ty.abs() > 1e-4
        || (sc - 1.0).abs() > 1e-4
        || rot.abs() > 1e-2
        || op < 0.999
    {
        let tx_pct = tx * 100.0;
        let ty_pct = ty * 100.0;
        Some(format!(
            "<div style=\"width:100%;height:100%;display:grid;place-items:center;opacity:{op:.3};transform:translate({tx_pct:.2}%,{ty_pct:.2}%) scale({sc:.3}) rotate({rot:.2}deg);\">{body}</div>"
        ))
    } else {
        Some(body)
    }
}

fn compute_caption_word_slices(clip: &Clip, caption: &CaptionBlock) -> Vec<(usize, f64, f64)> {
    if !clip.start_sec.is_finite() || !clip.duration_sec.is_finite() || clip.duration_sec <= 0.0 {
        return Vec::new();
    }
    let clip_end = clip.start_sec + clip.duration_sec;
    if !clip_end.is_finite() || clip_end <= clip.start_sec {
        return Vec::new();
    }
    let mut slices = Vec::with_capacity(caption.words.len());
    for (wi, word) in caption.words.iter().enumerate() {
        let raw_w_start = if word.start_sec.is_finite() {
            word.start_sec
        } else {
            clip.start_sec
        };
        let w_start = if wi == 0 {
            clip.start_sec
        } else {
            raw_w_start.clamp(clip.start_sec, clip_end)
        };
        let min_end = (w_start + 0.02).min(clip_end);
        let next_start = caption.words.get(wi + 1).and_then(|nw| {
            nw.start_sec
                .is_finite()
                .then(|| nw.start_sec.clamp(clip.start_sec, clip_end))
        });
        let raw_w_end = if word.end_sec.is_finite() {
            word.end_sec
        } else {
            clip_end
        };
        let w_end = if wi + 1 == caption.words.len() {
            clip_end
        } else {
            next_start.unwrap_or(raw_w_end).clamp(min_end, clip_end)
        };
        if w_end <= w_start + 1e-4 {
            continue;
        }
        slices.push((wi, w_start, w_end));
    }
    slices
}

fn find_active_caption_word_at(caption: &CaptionBlock, time_sec: f64) -> Option<usize> {
    if caption.words.is_empty() {
        return None;
    }
    if let Some((idx, _)) = caption.words.iter().enumerate().find(|(_, w)| {
        w.start_sec.is_finite()
            && w.end_sec.is_finite()
            && time_sec >= w.start_sec
            && time_sec <= w.end_sec
    }) {
        return Some(idx);
    }
    if let Some((idx, _)) = caption
        .words
        .iter()
        .enumerate()
        .rev()
        .find(|(_, w)| w.start_sec.is_finite() && time_sec >= w.start_sec)
    {
        return Some(idx);
    }
    Some(0)
}

fn collect_overlay_clips_with_layer(project: &Project) -> Vec<(usize, &Clip)> {
    let any_overlay_solo = project
        .tracks
        .iter()
        .any(|t| matches!(t.kind, TrackKind::Gfx | TrackKind::Text) && t.solo);
    let mut out = Vec::new();
    let mut layer_idx = 0usize;
    // Enforce explicit bottom-to-top Z-order: G1 (GFX) underneath, then T1, then T2 on top.
    // `project.tracks` stores overlay tracks top-to-bottom (`t2`, `t1`, `g1`), so iterate in reverse.
    for target_kind in [TrackKind::Gfx, TrackKind::Text] {
        for track in project.tracks.iter().rev() {
            if track.kind != target_kind || track.muted {
                continue;
            }
            if any_overlay_solo && !track.solo {
                continue;
            }
            for clip in &track.clips {
                if matches!(
                    clip.payload,
                    ClipKind::Gfx { .. } | ClipKind::Caption { .. }
                ) {
                    out.push((layer_idx, clip));
                }
            }
            layer_idx += 1;
        }
    }
    out
}

fn collect_overlay_clips(project: &Project) -> Vec<&Clip> {
    collect_overlay_clips_with_layer(project)
        .into_iter()
        .map(|(_, clip)| clip)
        .collect()
}

const CAPTION_OVERLAP_EPSILON_SEC: f64 = 1e-4;
const CAPTION_GAP_EPSILON_US: u64 = 100;

/// Escapes a local file path for use in an FFmpeg `ffconcat` `file` directive.
/// Wraps the path in single quotes and replaces embedded single quotes with `'\''`,
/// which is safe across macOS, Linux, and Windows paths including spaces and quotes.
pub fn escape_ffconcat_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('\'');
    for ch in raw.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

fn resolve_ffconcat_entry_path<'a>(playlist_path: &Path, entry_path: &'a Path) -> &'a Path {
    if entry_path.is_absolute() {
        return entry_path;
    }
    if let Some(playlist_dir) = playlist_path.parent()
        && !playlist_dir.as_os_str().is_empty()
        && let Ok(rel) = entry_path.strip_prefix(playlist_dir)
    {
        return rel;
    }
    entry_path
}

fn intervals_overlap(a_start: f64, a_end: f64, b_start: f64, b_end: f64) -> bool {
    a_start < b_end - CAPTION_OVERLAP_EPSILON_SEC && b_start < a_end - CAPTION_OVERLAP_EPSILON_SEC
}

fn ensure_transparent_gap_png(
    temp_dir: &Path,
    canvas_w: u32,
    canvas_h: u32,
    cache: &mut Option<PathBuf>,
) -> Result<PathBuf, MediaError> {
    if let Some(existing) = cache.as_ref() {
        return Ok(existing.clone());
    }
    if !temp_dir.as_os_str().is_empty() {
        fs::create_dir_all(temp_dir)?;
    }
    let w = canvas_w.max(2);
    let h = canvas_h.max(2);
    let rgba = vec![0u8; (w as usize) * (h as usize) * 4];
    let png_bytes = encode_png_rgba(w, h, &rgba)?;
    let gap_path = temp_dir.join("caption_gap_transparent.png");
    fs::write(&gap_path, png_bytes)?;
    *cache = Some(gap_path.clone());
    Ok(gap_path)
}

fn write_ffconcat_playlist(
    playlist_path: &Path,
    sorted_slices: &[OverlayImageSpec],
    gap_png_path: Option<&Path>,
) -> Result<Option<(f64, f64)>, MediaError> {
    if sorted_slices.is_empty() {
        return Ok(None);
    }
    let lane_start = sorted_slices[0].start_sec;
    let lane_end = sorted_slices
        .iter()
        .map(|s| s.end_sec)
        .fold(lane_start, f64::max);
    if !lane_start.is_finite() || !lane_end.is_finite() || lane_end <= lane_start + 1e-6 {
        return Ok(None);
    }

    let mut content = String::from("ffconcat version 1.0\n");
    let mut emitted_us: u64 = 0;
    let mut last_file_path: Option<&Path> = None;

    for slice in sorted_slices {
        if !slice.start_sec.is_finite() || !slice.end_sec.is_finite() {
            continue;
        }
        let slice_start_us = ((slice.start_sec - lane_start).max(0.0) * 1_000_000.0).round() as u64;
        let slice_end_us = ((slice.end_sec - lane_start).max(0.0) * 1_000_000.0).round() as u64;

        if slice_start_us > emitted_us.saturating_add(CAPTION_GAP_EPSILON_US)
            && let Some(gap_path) = gap_png_path
        {
            let gap_us = slice_start_us - emitted_us;
            let resolved_gap = resolve_ffconcat_entry_path(playlist_path, gap_path);
            content.push_str(&format!(
                "file {}\nduration {:.6}\n",
                escape_ffconcat_path(resolved_gap),
                gap_us as f64 / 1_000_000.0
            ));
            emitted_us += gap_us;
        }

        if slice_end_us <= emitted_us {
            continue;
        }
        let dur_us = slice_end_us - emitted_us;
        let resolved_slice = resolve_ffconcat_entry_path(playlist_path, &slice.path);
        content.push_str(&format!(
            "file {}\nduration {:.6}\n",
            escape_ffconcat_path(resolved_slice),
            dur_us as f64 / 1_000_000.0
        ));
        emitted_us += dur_us;
        last_file_path = Some(&slice.path);
    }

    let Some(final_path) = last_file_path else {
        return Ok(None);
    };
    // Per FFmpeg concat demuxer rules, repeat the final `file` directive without a duration
    // so the last caption frame displays through its full `end_sec`.
    let resolved_final = resolve_ffconcat_entry_path(playlist_path, final_path);
    content.push_str(&format!("file {}\n", escape_ffconcat_path(resolved_final)));

    if let Some(parent) = playlist_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(playlist_path, content)?;
    Ok(Some((lane_start, lane_end)))
}

fn lane_has_inter_slice_gap(sorted_slices: &[OverlayImageSpec]) -> bool {
    if sorted_slices.len() < 2 {
        return false;
    }
    let lane_start = sorted_slices[0].start_sec;
    let mut emitted_us: u64 = 0;
    for slice in sorted_slices {
        if !slice.start_sec.is_finite() || !slice.end_sec.is_finite() {
            continue;
        }
        let slice_start_us = ((slice.start_sec - lane_start).max(0.0) * 1_000_000.0).round() as u64;
        let slice_end_us = ((slice.end_sec - lane_start).max(0.0) * 1_000_000.0).round() as u64;
        if slice_start_us > emitted_us.saturating_add(CAPTION_GAP_EPSILON_US) {
            return true;
        }
        if slice_end_us > emitted_us {
            emitted_us = slice_end_us;
        }
    }
    false
}

fn pack_caption_run_into_lanes(
    clips: Vec<Vec<OverlayImageSpec>>,
    temp_dir: &Path,
    canvas_w: u32,
    canvas_h: u32,
    lane_counter: &mut usize,
    gap_png_cache: &mut Option<PathBuf>,
) -> Result<Vec<OverlayImageSpec>, MediaError> {
    if clips.is_empty() {
        return Ok(Vec::new());
    }

    // Partition caption clips into the minimum number of non-overlapping lanes while preserving
    // intra-track Z-order: a later clip can only be placed into lane `k` if its span does not
    // overlap any clip in lane `k` or any higher lane `j > k`. Keeping each clip's word slices
    // together avoids splitting a single clip across lanes.
    let mut lanes: Vec<Vec<OverlayImageSpec>> = Vec::new();
    let mut lane_spans: Vec<Vec<(f64, f64)>> = Vec::new();
    for clip_slices in clips {
        let valid: Vec<OverlayImageSpec> = clip_slices
            .into_iter()
            .filter(|s| {
                s.start_sec.is_finite() && s.end_sec.is_finite() && s.end_sec > s.start_sec + 1e-6
            })
            .collect();
        if valid.is_empty() {
            continue;
        }
        let clip_start = valid
            .iter()
            .map(|s| s.start_sec)
            .fold(f64::INFINITY, f64::min);
        let clip_end = valid
            .iter()
            .map(|s| s.end_sec)
            .fold(f64::NEG_INFINITY, f64::max);

        let mut target_lane: Option<usize> = None;
        for candidate in (0..lane_spans.len()).rev() {
            let overlaps_candidate = lane_spans[candidate]
                .iter()
                .any(|&(s, e)| intervals_overlap(s, e, clip_start, clip_end));
            if overlaps_candidate {
                break;
            }
            target_lane = Some(candidate);
        }
        if let Some(idx) = target_lane {
            lanes[idx].extend(valid);
            lane_spans[idx].push((clip_start, clip_end));
        } else {
            lanes.push(valid);
            lane_spans.push(vec![(clip_start, clip_end)]);
        }
    }

    let mut out = Vec::with_capacity(lanes.len());
    for mut lane in lanes {
        lane.sort_by(|a, b| {
            a.start_sec
                .total_cmp(&b.start_sec)
                .then_with(|| a.end_sec.total_cmp(&b.end_sec))
        });
        if lane.len() == 1 {
            out.push(lane.remove(0));
            continue;
        }
        let gap_png = if lane_has_inter_slice_gap(&lane) {
            Some(ensure_transparent_gap_png(
                temp_dir,
                canvas_w,
                canvas_h,
                gap_png_cache,
            )?)
        } else {
            None
        };
        *lane_counter += 1;
        let playlist_path = temp_dir.join(format!("caption_lane_{}.ffconcat", *lane_counter));
        if let Some((lane_start, lane_end)) =
            write_ffconcat_playlist(&playlist_path, &lane, gap_png.as_deref())?
        {
            out.push(OverlayImageSpec::concat(
                playlist_path,
                lane_start,
                lane_end,
            ));
        }
    }
    Ok(out)
}

fn pack_rendered_overlay_runs(
    rendered_clips: Vec<(usize, bool, Vec<OverlayImageSpec>)>,
    temp_dir: &Path,
    canvas_w: u32,
    canvas_h: u32,
) -> Result<Vec<OverlayImageSpec>, MediaError> {
    let mut final_specs = Vec::new();
    let mut pending_layer: Option<usize> = None;
    let mut pending_captions: Vec<Vec<OverlayImageSpec>> = Vec::new();
    let mut lane_counter = 0usize;
    let mut gap_png_cache: Option<PathBuf> = None;

    for (layer_idx, is_caption, clip_specs) in rendered_clips {
        if clip_specs.is_empty() {
            continue;
        }
        if is_caption {
            if pending_layer.is_some_and(|prev| prev != layer_idx) {
                let flushed = pack_caption_run_into_lanes(
                    std::mem::take(&mut pending_captions),
                    temp_dir,
                    canvas_w,
                    canvas_h,
                    &mut lane_counter,
                    &mut gap_png_cache,
                )?;
                final_specs.extend(flushed);
            }
            pending_layer = Some(layer_idx);
            pending_captions.push(clip_specs);
        } else {
            if !pending_captions.is_empty() {
                let flushed = pack_caption_run_into_lanes(
                    std::mem::take(&mut pending_captions),
                    temp_dir,
                    canvas_w,
                    canvas_h,
                    &mut lane_counter,
                    &mut gap_png_cache,
                )?;
                final_specs.extend(flushed);
                pending_layer = None;
            }
            final_specs.extend(clip_specs);
        }
    }

    if !pending_captions.is_empty() {
        let flushed = pack_caption_run_into_lanes(
            pending_captions,
            temp_dir,
            canvas_w,
            canvas_h,
            &mut lane_counter,
            &mut gap_png_cache,
        )?;
        final_specs.extend(flushed);
    }

    Ok(final_specs)
}

const DEFAULT_MAX_OVERLAY_WORKERS: usize = 4;
const MAX_CONFIGURED_OVERLAY_WORKERS: usize = 8;

fn resolve_overlay_worker_count(
    clip_count: usize,
    total_frames: usize,
    env_override: Option<usize>,
) -> usize {
    if clip_count <= 1 || total_frames <= 4 {
        return 1;
    }
    let desired = env_override
        .filter(|&n| n > 0)
        .map(|n| n.clamp(1, MAX_CONFIGURED_OVERLAY_WORKERS))
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(2)
                .clamp(1, DEFAULT_MAX_OVERLAY_WORKERS)
        });
    desired.min(clip_count).max(1)
}

struct OverlayRenderContext<'a> {
    chrome: &'a Path,
    brand_tokens: &'a BrandTokens,
    assets: &'a [SavedCodeAsset],
    brand_fonts: &'a [BrandFontData],
    temp_dir: &'a Path,
    canvas_w: u32,
    canvas_h: u32,
    gfx_w: u32,
    gfx_h: u32,
    gfx_dpr: f64,
    overlay_fps: f64,
    max_anim_frames: usize,
}

fn render_single_overlay_clip<F>(
    ctx: &OverlayRenderContext<'_>,
    mut cdp: Option<&mut ChromiumCdpSession>,
    clip_slot: usize,
    clip: &Clip,
    mut on_frame_done: F,
) -> Result<Vec<OverlayImageSpec>, MediaError>
where
    F: FnMut(),
{
    if !clip.start_sec.is_finite() || !clip.duration_sec.is_finite() || clip.duration_sec <= 0.0 {
        return Ok(Vec::new());
    }
    let clip_end = clip.start_sec + clip.duration_sec;
    if !clip_end.is_finite() {
        return Ok(Vec::new());
    }

    let mut out = Vec::new();
    match &clip.payload {
        ClipKind::Gfx { .. } => {
            let Some(body_html) = resolve_gfx_body_html(clip, ctx.assets) else {
                return Ok(Vec::new());
            };
            if has_dynamic_gfx_animation(&body_html) && clip.duration_sec > 0.1 {
                let raw_frames = (clip.duration_sec * ctx.overlay_fps).ceil() as usize;
                let frame_count = raw_frames.clamp(2, ctx.max_anim_frames);
                // Never clamp effective_fps upward to 1.0 on long animated clips (> max_anim_frames sec)
                let effective_fps = (frame_count as f64 / clip.duration_sec).clamp(0.001, 30.0);
                let seq_dir = ctx.temp_dir.join(format!("gfx_seq_{clip_slot}"));
                fs::create_dir_all(&seq_dir)?;

                if let Some(session) = cdp.as_mut() {
                    // Load ONCE in opaque origin, then seek + screenshot in-process over CDP
                    session.set_viewport(ctx.gfx_w, ctx.gfx_h, ctx.gfx_dpr)?;
                    let doc = build_overlay_html(
                        &body_html,
                        ctx.brand_tokens,
                        ctx.brand_fonts,
                        clip.duration_sec,
                        0.0,
                    );
                    session.load_html(&doc)?;
                    let mut hold_tracker = StaticHoldTracker::default();
                    for f in 0..frame_count {
                        let t = if frame_count <= 1 {
                            0.0
                        } else {
                            (f as f64 / (frame_count - 1) as f64) * clip.duration_sec
                        };
                        let png_path = seq_dir.join(format!("frame_{:06}.png", f + 1));
                        let state_val = session.evaluate_js(&build_static_hold_probe_js(t))?;
                        let (anim_pending, sig) = parse_static_hold_eval(&state_val);
                        if !hold_tracker.try_reuse_previous(&png_path, anim_pending, sig)? {
                            session.capture_png(&png_path)?;
                            hold_tracker.record_captured(png_path, anim_pending, sig.to_string());
                        }
                        on_frame_done();
                    }
                } else {
                    for f in 0..frame_count {
                        let t = if frame_count <= 1 {
                            0.0
                        } else {
                            (f as f64 / (frame_count - 1) as f64) * clip.duration_sec
                        };
                        let png_path = seq_dir.join(format!("frame_{:06}.png", f + 1));
                        let doc = build_overlay_html(
                            &body_html,
                            ctx.brand_tokens,
                            ctx.brand_fonts,
                            clip.duration_sec,
                            t,
                        );
                        run_chromium_screenshot(
                            ctx.chrome,
                            &doc,
                            &png_path,
                            ctx.gfx_w,
                            ctx.gfx_h,
                            ctx.gfx_dpr,
                            ctx.temp_dir,
                        )?;
                        on_frame_done();
                    }
                }

                out.push(OverlayImageSpec::sequence(
                    seq_dir.join("frame_%06d.png"),
                    clip.start_sec,
                    clip_end,
                    effective_fps,
                ));
            } else {
                let png_path = ctx.temp_dir.join(format!("overlay_{clip_slot}.png"));
                let mid_sec = (clip.duration_sec * 0.5).max(0.0);
                let doc = build_overlay_html(
                    &body_html,
                    ctx.brand_tokens,
                    ctx.brand_fonts,
                    clip.duration_sec,
                    mid_sec,
                );
                if let Some(session) = cdp.as_mut() {
                    session.set_viewport(ctx.gfx_w, ctx.gfx_h, ctx.gfx_dpr)?;
                    session.load_html(&doc)?;
                    session.capture_png(&png_path)?;
                } else {
                    run_chromium_screenshot(
                        ctx.chrome,
                        &doc,
                        &png_path,
                        ctx.gfx_w,
                        ctx.gfx_h,
                        ctx.gfx_dpr,
                        ctx.temp_dir,
                    )?;
                }
                on_frame_done();
                out.push(OverlayImageSpec::single(png_path, clip.start_sec, clip_end));
            }
        }
        ClipKind::Caption { caption } => {
            if caption.words.len() > 1 {
                let slices = compute_caption_word_slices(clip, caption);
                if slices.is_empty() {
                    return Ok(Vec::new());
                }
                if let Some(session) = cdp.as_mut() {
                    // Load ONCE in opaque origin, then update active word per slice via CDP
                    session.set_viewport(ctx.canvas_w, ctx.canvas_h, 1.0)?;
                    let body_html = build_caption_overlay_html(
                        clip,
                        caption,
                        Some(slices[0].0),
                        ctx.canvas_w,
                        ctx.canvas_h,
                    );
                    let doc = build_overlay_html(
                        &body_html,
                        ctx.brand_tokens,
                        ctx.brand_fonts,
                        clip.duration_sec,
                        0.0,
                    );
                    session.load_html(&doc)?;
                    for (slice_idx, (wi, w_start, w_end)) in slices.into_iter().enumerate() {
                        let png_path = ctx
                            .temp_dir
                            .join(format!("caption_{clip_slot}_{slice_idx}.png"));
                        session.evaluate_js(&format!("window.__solarisSetCaptionWord({wi});"))?;
                        session.capture_png(&png_path)?;
                        on_frame_done();
                        out.push(OverlayImageSpec::single(png_path, w_start, w_end));
                    }
                } else {
                    for (slice_idx, (wi, w_start, w_end)) in slices.into_iter().enumerate() {
                        let body_html = build_caption_overlay_html(
                            clip,
                            caption,
                            Some(wi),
                            ctx.canvas_w,
                            ctx.canvas_h,
                        );
                        let png_path = ctx
                            .temp_dir
                            .join(format!("caption_{clip_slot}_{slice_idx}.png"));
                        let doc = build_overlay_html(
                            &body_html,
                            ctx.brand_tokens,
                            ctx.brand_fonts,
                            w_end - w_start,
                            0.0,
                        );
                        run_chromium_screenshot(
                            ctx.chrome,
                            &doc,
                            &png_path,
                            ctx.canvas_w,
                            ctx.canvas_h,
                            1.0,
                            ctx.temp_dir,
                        )?;
                        on_frame_done();
                        out.push(OverlayImageSpec::single(png_path, w_start, w_end));
                    }
                }
            } else {
                let active = (!caption.words.is_empty()).then_some(0);
                let body_html =
                    build_caption_overlay_html(clip, caption, active, ctx.canvas_w, ctx.canvas_h);
                let png_path = ctx.temp_dir.join(format!("caption_{clip_slot}.png"));
                let doc = build_overlay_html(
                    &body_html,
                    ctx.brand_tokens,
                    ctx.brand_fonts,
                    clip.duration_sec,
                    0.0,
                );
                if let Some(session) = cdp.as_mut() {
                    session.set_viewport(ctx.canvas_w, ctx.canvas_h, 1.0)?;
                    session.load_html(&doc)?;
                    session.capture_png(&png_path)?;
                } else {
                    run_chromium_screenshot(
                        ctx.chrome,
                        &doc,
                        &png_path,
                        ctx.canvas_w,
                        ctx.canvas_h,
                        1.0,
                        ctx.temp_dir,
                    )?;
                }
                on_frame_done();
                out.push(OverlayImageSpec::single(png_path, clip.start_sec, clip_end));
            }
        }
        _ => {}
    }
    Ok(out)
}

fn build_static_hold_probe_js(t: f64) -> String {
    format!(
        "(() => {{ \
            window.__solarisSeek({t:.6}); \
            void document.body.offsetHeight; \
            let anim = typeof window.__solarisOnSeek === 'function'; \
            if (!anim && typeof document.getAnimations === 'function') {{ \
                for (const a of document.getAnimations()) {{ \
                    if (a.playState === 'running') {{ anim = true; break; }} \
                    const timing = a.effect && a.effect.getComputedTiming ? a.effect.getComputedTiming() : null; \
                    if (timing && typeof a.currentTime === 'number' && isFinite(a.currentTime)) {{ \
                        const delay = typeof timing.delay === 'number' ? timing.delay : 0; \
                        const endTime = typeof timing.endTime === 'number' ? timing.endTime : 0; \
                        if (a.currentTime >= delay - 0.5 && a.currentTime < endTime - 0.5) {{ anim = true; break; }} \
                    }} \
                }} \
            }} \
            if (!anim) {{ \
                const roots = []; \
                if (window.gsap && window.gsap.globalTimeline) roots.push(window.gsap.globalTimeline); \
                if (window.__timelines && typeof window.__timelines === 'object') {{ \
                    for (const tl of Object.values(window.__timelines)) {{ if (tl) roots.push(tl); }} \
                }} \
                for (const root of roots) {{ \
                    if (typeof root.getChildren !== 'function') continue; \
                    for (const tw of root.getChildren(true, true, false)) {{ \
                        const dur = typeof tw.totalDuration === 'function' ? tw.totalDuration() : 0; \
                        if (!(dur > 0)) continue; \
                        const tt = typeof tw.totalTime === 'function' ? tw.totalTime() : 0; \
                        const pt = tw.parent && typeof tw.parent.time === 'function' ? tw.parent.time() : tt; \
                        const st = typeof tw.startTime === 'function' ? tw.startTime() : 0; \
                        const et = typeof tw.endTime === 'function' ? tw.endTime() : dur; \
                        const rep = typeof tw.repeat === 'function' ? tw.repeat() : 0; \
                        if ((tt > 1e-6 && tt < dur - 1e-6) || (pt >= st - 1e-6 && pt < et - 1e-6) || (rep === -1 && pt >= st - 1e-6)) {{ \
                            anim = true; \
                            break; \
                        }} \
                    }} \
                    if (anim) break; \
                }} \
            }} \
            const els = Array.from(document.querySelectorAll('*')).slice(0, 64).map(el => {{ \
                const s = getComputedStyle(el); \
                return s.opacity + '|' + s.transform + '|' + (el.textContent ? el.textContent.length : 0); \
            }}).join(';'); \
            return {{ anim_pending: anim, sig: els }}; \
        }})()"
    )
}

fn parse_static_hold_eval(eval_res: &serde_json::Value) -> (bool, &str) {
    let val = eval_res
        .get("result")
        .and_then(|r| r.get("value"))
        .unwrap_or(eval_res);
    let anim_pending = val
        .get("anim_pending")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let sig = val.get("sig").and_then(|v| v.as_str()).unwrap_or_default();
    (anim_pending, sig)
}

#[derive(Debug, Default)]
struct StaticHoldTracker {
    last_png_path: Option<PathBuf>,
    last_anim_pending: bool,
    last_signature: Option<String>,
    reused_count: usize,
}

impl StaticHoldTracker {
    fn try_reuse_previous(
        &mut self,
        dest_png: &Path,
        anim_pending: bool,
        signature: &str,
    ) -> Result<bool, MediaError> {
        if anim_pending || self.last_anim_pending {
            return Ok(false);
        }
        let (Some(prev_path), Some(prev_sig)) = (&self.last_png_path, &self.last_signature) else {
            return Ok(false);
        };
        if prev_sig != signature || !prev_path.exists() {
            return Ok(false);
        }
        if fs::hard_link(prev_path, dest_png).is_err() {
            fs::copy(prev_path, dest_png)?;
        }
        self.reused_count += 1;
        Ok(true)
    }

    fn record_captured(&mut self, png_path: PathBuf, anim_pending: bool, signature: String) {
        self.last_png_path = Some(png_path);
        self.last_anim_pending = anim_pending;
        self.last_signature = Some(signature);
    }
}

/// Renders unmuted `G1` (`Gfx`), `T1` (`Text`), and `T2` (`Text`) clips to transparent RGBA PNGs
/// (or multi-frame RGBA sequences for animated GFX / word-synced captions) via Headless Chromium.
/// Enforces bottom-to-top `G1 -> T1 -> T2` Z-order so `T2` renders cleanly on top of `T1`, and
/// both render on top of `G1`.
pub fn render_project_overlays_via_chromium_with_progress<F>(
    toolchain: &MediaToolchain,
    project: &Project,
    brand_tokens: &BrandTokens,
    assets: &[SavedCodeAsset],
    brand_fonts: &[BrandFontData],
    temp_dir: &Path,
    mut on_progress: F,
) -> Result<Vec<OverlayImageSpec>, MediaError>
where
    F: FnMut(OverlayRenderProgress),
{
    let overlay_clips = collect_overlay_clips_with_layer(project);
    if overlay_clips.is_empty() {
        return Ok(Vec::new());
    }

    let chrome = toolchain.chromium_path.as_ref().ok_or_else(|| {
        MediaError::ToolchainUnavailable(
            "headless Chromium not found; cannot render G1/T1/T2 overlays".to_string(),
        )
    })?;

    if !temp_dir.as_os_str().is_empty() {
        fs::create_dir_all(temp_dir)?;
    }

    let w = project.canvas.width.max(2);
    let h = project.canvas.height.max(2);
    let (gfx_w, gfx_h, gfx_dpr) = gfx_design_viewport(w, h);
    let project_fps = (project.canvas.fps_num.max(1) as f64 / project.canvas.fps_den.max(1) as f64)
        .clamp(1.0, 60.0);
    let max_anim_frames = std::env::var("SOLARIS_GFX_MAX_FRAMES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(DEFAULT_MAX_ANIMATED_FRAMES);

    let overlay_fps = project_fps.min(30.0);
    let total_frames: usize = overlay_clips
        .iter()
        .filter(|(_, c)| {
            c.start_sec.is_finite() && c.duration_sec.is_finite() && c.duration_sec > 0.0
        })
        .map(|(_, clip)| match &clip.payload {
            ClipKind::Gfx { .. } => {
                let Some(body_html) = resolve_gfx_body_html(clip, assets) else {
                    return 0;
                };
                if has_dynamic_gfx_animation(&body_html) && clip.duration_sec > 0.1 {
                    let raw_frames = (clip.duration_sec * overlay_fps).ceil() as usize;
                    raw_frames.clamp(2, max_anim_frames)
                } else {
                    1
                }
            }
            ClipKind::Caption { caption } => {
                if caption.words.len() > 1 {
                    compute_caption_word_slices(clip, caption).len()
                } else {
                    1
                }
            }
            _ => 0,
        })
        .sum::<usize>()
        .max(1);

    let env_workers = std::env::var("SOLARIS_GFX_WORKERS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok());
    let worker_count = resolve_overlay_worker_count(overlay_clips.len(), total_frames, env_workers);

    on_progress(OverlayRenderProgress {
        completed_frames: 0,
        total_frames,
        stage_label: if worker_count > 1 {
            format!("Launching {worker_count} Chromium workers for {total_frames} overlay frame(s)")
        } else {
            format!("Launching Chromium for {total_frames} overlay frame(s)")
        },
    });

    let ctx = OverlayRenderContext {
        chrome,
        brand_tokens,
        assets,
        brand_fonts,
        temp_dir,
        canvas_w: w,
        canvas_h: h,
        gfx_w,
        gfx_h,
        gfx_dpr,
        overlay_fps,
        max_anim_frames,
    };

    if worker_count <= 1 {
        let mut cdp = match ChromiumCdpSession::launch(chrome, w, h, temp_dir) {
            Ok(session) => Some(session),
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "persistent CDP Chromium session unavailable; falling back to single-shot CLI screenshots"
                );
                None
            }
        };
        let mut completed_frames = 0usize;
        let mut rendered_clips = Vec::with_capacity(overlay_clips.len());
        for (clip_slot, (layer_idx, clip)) in overlay_clips.into_iter().enumerate() {
            let is_caption = matches!(clip.payload, ClipKind::Caption { .. });
            let clip_specs =
                render_single_overlay_clip(&ctx, cdp.as_mut(), clip_slot + 1, clip, || {
                    completed_frames += 1;
                    on_progress(OverlayRenderProgress {
                        completed_frames,
                        total_frames,
                        stage_label: format!(
                            "Rendering GFX & captions ({completed_frames}/{total_frames} frames)"
                        ),
                    });
                })?;
            rendered_clips.push((layer_idx, is_caption, clip_specs));
        }
        return pack_rendered_overlay_runs(rendered_clips, temp_dir, w, h);
    }

    // Multi-worker parallel Chromium pool: each worker owns an isolated CDP session and pulls
    // clips from a shared queue; results are sorted by original clip index to preserve Z-order.
    let queue: Mutex<VecDeque<(usize, usize, &Clip)>> = Mutex::new(
        overlay_clips
            .into_iter()
            .enumerate()
            .map(|(i, (layer_idx, c))| (i + 1, layer_idx, c))
            .collect(),
    );
    struct RenderedOverlayClip {
        clip_slot: usize,
        layer_idx: usize,
        is_caption: bool,
        specs: Vec<OverlayImageSpec>,
    }
    let results: Mutex<Vec<RenderedOverlayClip>> = Mutex::new(Vec::new());
    let first_error: Mutex<Option<MediaError>> = Mutex::new(None);
    let abort_flag = AtomicBool::new(false);
    let completed_counter = AtomicUsize::new(0);
    let (prog_tx, prog_rx) = mpsc::channel::<OverlayRenderProgress>();

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let ctx_ref = &ctx;
            let queue_ref = &queue;
            let results_ref = &results;
            let err_ref = &first_error;
            let abort_ref = &abort_flag;
            let counter_ref = &completed_counter;
            let tx = prog_tx.clone();
            scope.spawn(move || {
                let mut cdp = match ChromiumCdpSession::launch(
                    ctx_ref.chrome,
                    ctx_ref.canvas_w,
                    ctx_ref.canvas_h,
                    ctx_ref.temp_dir,
                ) {
                    Ok(session) => Some(session),
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            "persistent CDP Chromium worker unavailable; falling back to single-shot CLI screenshots"
                        );
                        None
                    }
                };
                loop {
                    if abort_ref.load(Ordering::Relaxed) {
                        break;
                    }
                    let next_item = queue_ref.lock().ok().and_then(|mut q| q.pop_front());
                    let Some((clip_slot, layer_idx, clip)) = next_item else {
                        break;
                    };
                    let is_caption = matches!(clip.payload, ClipKind::Caption { .. });
                    match render_single_overlay_clip(ctx_ref, cdp.as_mut(), clip_slot, clip, || {
                        let done = counter_ref.fetch_add(1, Ordering::Relaxed) + 1;
                        let _ = tx.send(OverlayRenderProgress {
                            completed_frames: done,
                            total_frames,
                            stage_label: format!(
                                "Rendering GFX & captions ({done}/{total_frames} frames)"
                            ),
                        });
                    }) {
                        Ok(clip_specs) => {
                            if let Ok(mut guard) = results_ref.lock() {
                                guard.push(RenderedOverlayClip {
                                    clip_slot,
                                    layer_idx,
                                    is_caption,
                                    specs: clip_specs,
                                });
                            }
                        }
                        Err(err) => {
                            abort_ref.store(true, Ordering::Relaxed);
                            if let Ok(mut guard) = err_ref.lock() && guard.is_none() {
                                *guard = Some(err);
                            }
                            break;
                        }
                    }
                }
            });
        }
        drop(prog_tx);
        let mut max_completed = 0usize;
        for prog in prog_rx {
            if prog.completed_frames > max_completed {
                max_completed = prog.completed_frames;
                on_progress(prog);
            }
        }
    });

    if let Some(err) = first_error.into_inner().ok().flatten() {
        return Err(err);
    }
    let mut ordered = results.into_inner().unwrap_or_default();
    ordered.sort_by_key(|item| item.clip_slot);
    let rendered_clips = ordered
        .into_iter()
        .map(|item| (item.layer_idx, item.is_caption, item.specs))
        .collect();
    pack_rendered_overlay_runs(rendered_clips, temp_dir, w, h)
}

struct BatchOverlayClipJob<'a> {
    clip_idx: usize,
    clip: &'a Clip,
    samples: Vec<(usize, f64, f64)>,
}

struct BatchOverlayRenderContext<'a> {
    chrome: &'a Path,
    brand_tokens: &'a BrandTokens,
    saved_assets: &'a [SavedCodeAsset],
    brand_fonts: &'a [BrandFontFace],
    temp_dir: &'a Path,
    canvas_w: u32,
    canvas_h: u32,
    gfx_w: u32,
    gfx_h: u32,
    gfx_dpr: f64,
}

fn render_batch_overlay_clip_job(
    ctx: &BatchOverlayRenderContext<'_>,
    mut cdp: Option<&mut ChromiumCdpSession>,
    job: &BatchOverlayClipJob<'_>,
) -> Result<Vec<(usize, usize, PathBuf)>, MediaError> {
    let mut rendered = Vec::with_capacity(job.samples.len());
    match &job.clip.payload {
        ClipKind::Gfx { .. } => {
            let Some(body_html) = resolve_gfx_body_html(job.clip, ctx.saved_assets) else {
                return Ok(rendered);
            };
            if let Some(session) = cdp.as_mut() {
                let first_local_t = job.samples[0].2;
                let doc = build_overlay_html(
                    &body_html,
                    ctx.brand_tokens,
                    ctx.brand_fonts,
                    job.clip.duration_sec,
                    first_local_t,
                );
                session.set_viewport(ctx.gfx_w, ctx.gfx_h, ctx.gfx_dpr)?;
                session.load_html(&doc)?;
                for &(ts_idx, _time_sec, local_t) in &job.samples {
                    let png_path = ctx
                        .temp_dir
                        .join(format!("batch_overlay_{ts_idx}_{}.png", job.clip_idx));
                    session.evaluate_js(&format!(
                        "window.__solarisSeek({local_t:.6}); void document.body.offsetHeight;"
                    ))?;
                    session.capture_png(&png_path)?;
                    rendered.push((ts_idx, job.clip_idx, png_path));
                }
            } else {
                for &(ts_idx, _time_sec, local_t) in &job.samples {
                    let png_path = ctx
                        .temp_dir
                        .join(format!("batch_overlay_{ts_idx}_{}.png", job.clip_idx));
                    let doc = build_overlay_html(
                        &body_html,
                        ctx.brand_tokens,
                        ctx.brand_fonts,
                        job.clip.duration_sec,
                        local_t,
                    );
                    run_chromium_screenshot(
                        ctx.chrome,
                        &doc,
                        &png_path,
                        ctx.gfx_w,
                        ctx.gfx_h,
                        ctx.gfx_dpr,
                        ctx.temp_dir,
                    )?;
                    rendered.push((ts_idx, job.clip_idx, png_path));
                }
            }
        }
        ClipKind::Caption { caption } => {
            if let Some(session) = cdp.as_mut() {
                let first_active = find_active_caption_word_at(caption, job.samples[0].1);
                let body_html = build_caption_overlay_html(
                    job.clip,
                    caption,
                    first_active,
                    ctx.canvas_w,
                    ctx.canvas_h,
                );
                let doc = build_overlay_html(
                    &body_html,
                    ctx.brand_tokens,
                    ctx.brand_fonts,
                    job.clip.duration_sec,
                    job.samples[0].2,
                );
                session.set_viewport(ctx.canvas_w, ctx.canvas_h, 1.0)?;
                session.load_html(&doc)?;
                for &(ts_idx, time_sec, local_t) in &job.samples {
                    let png_path = ctx
                        .temp_dir
                        .join(format!("batch_overlay_{ts_idx}_{}.png", job.clip_idx));
                    if !caption.words.is_empty() {
                        let active_idx = find_active_caption_word_at(caption, time_sec);
                        let js_idx = active_idx
                            .map(|i| i.to_string())
                            .unwrap_or_else(|| "null".to_string());
                        session
                            .evaluate_js(&format!("window.__solarisSetCaptionWord({js_idx});"))?;
                    }
                    session.evaluate_js(&format!(
                        "window.__solarisSeek({local_t:.6}); void document.body.offsetHeight;"
                    ))?;
                    session.capture_png(&png_path)?;
                    rendered.push((ts_idx, job.clip_idx, png_path));
                }
            } else {
                for &(ts_idx, time_sec, local_t) in &job.samples {
                    let active_idx = find_active_caption_word_at(caption, time_sec);
                    let body_html = build_caption_overlay_html(
                        job.clip,
                        caption,
                        active_idx,
                        ctx.canvas_w,
                        ctx.canvas_h,
                    );
                    let png_path = ctx
                        .temp_dir
                        .join(format!("batch_overlay_{ts_idx}_{}.png", job.clip_idx));
                    let doc = build_overlay_html(
                        &body_html,
                        ctx.brand_tokens,
                        ctx.brand_fonts,
                        job.clip.duration_sec,
                        local_t,
                    );
                    run_chromium_screenshot(
                        ctx.chrome,
                        &doc,
                        &png_path,
                        ctx.canvas_w,
                        ctx.canvas_h,
                        1.0,
                        ctx.temp_dir,
                    )?;
                    rendered.push((ts_idx, job.clip_idx, png_path));
                }
            }
        }
        _ => {}
    }
    Ok(rendered)
}

/// Renders all unmuted active `G1 -> T1 -> T2` clips across a batch of `timestamps_sec` into
/// transparent RGBA PNGs, grouping renders by clip so Chromium navigates to each clip document
/// once and seeks via `window.__solarisSeek` across active timestamps using a single persistent
/// `ChromiumCdpSession` or a bounded worker pool.
pub fn render_batch_frame_overlays_via_chromium(
    toolchain: &MediaToolchain,
    project: &Project,
    timestamps_sec: &[f64],
    brand_tokens: &BrandTokens,
    saved_assets: &[SavedCodeAsset],
    brand_fonts: &[BrandFontFace],
    temp_dir: &Path,
) -> Result<Vec<Result<Vec<PathBuf>, MediaError>>, MediaError> {
    if timestamps_sec.is_empty() {
        return Ok(Vec::new());
    }

    let valid_mask: Vec<bool> = timestamps_sec
        .iter()
        .map(|t| t.is_finite() && *t >= 0.0)
        .collect();

    let overlay_clips = collect_overlay_clips(project);
    let mut clip_jobs: Vec<BatchOverlayClipJob<'_>> = Vec::new();
    for (clip_idx, clip) in overlay_clips.into_iter().enumerate() {
        if !clip.start_sec.is_finite() || !clip.duration_sec.is_finite() || clip.duration_sec <= 0.0
        {
            continue;
        }
        if matches!(clip.payload, ClipKind::Gfx { .. })
            && resolve_gfx_body_html(clip, saved_assets).is_none()
        {
            continue;
        }
        let samples: Vec<(usize, f64, f64)> = timestamps_sec
            .iter()
            .enumerate()
            .filter(|&(ts_idx, &time_sec)| {
                valid_mask[ts_idx]
                    && time_sec >= clip.start_sec
                    && time_sec < clip.start_sec + clip.duration_sec
            })
            .map(|(ts_idx, &time_sec)| {
                let local_t = (time_sec - clip.start_sec).clamp(0.0, clip.duration_sec);
                (ts_idx, time_sec, local_t)
            })
            .collect();
        if !samples.is_empty() {
            clip_jobs.push(BatchOverlayClipJob {
                clip_idx,
                clip,
                samples,
            });
        }
    }

    if clip_jobs.is_empty() {
        return Ok(valid_mask
            .into_iter()
            .map(|valid| {
                if valid {
                    Ok(Vec::new())
                } else {
                    Err(MediaError::ParseError(
                        "time_sec must be finite and >= 0".to_string(),
                    ))
                }
            })
            .collect());
    }

    let chrome = toolchain.chromium_path.as_ref().ok_or_else(|| {
        MediaError::ToolchainUnavailable(
            "headless Chromium not found; cannot render batch frame overlays".to_string(),
        )
    })?;

    if !temp_dir.as_os_str().is_empty() {
        fs::create_dir_all(temp_dir)?;
    }

    let w = project.canvas.width.max(2);
    let h = project.canvas.height.max(2);
    let (gfx_w, gfx_h, gfx_dpr) = gfx_design_viewport(w, h);
    let total_renders: usize = clip_jobs.iter().map(|j| j.samples.len()).sum();
    let env_workers = std::env::var("SOLARIS_GFX_WORKERS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok());
    let worker_count = resolve_overlay_worker_count(clip_jobs.len(), total_renders, env_workers);

    let ctx = BatchOverlayRenderContext {
        chrome,
        brand_tokens,
        saved_assets,
        brand_fonts,
        temp_dir,
        canvas_w: w,
        canvas_h: h,
        gfx_w,
        gfx_h,
        gfx_dpr,
    };

    let mut per_ts_layers: Vec<Vec<(usize, PathBuf)>> = vec![Vec::new(); timestamps_sec.len()];
    let mut per_ts_errors: Vec<Option<String>> = vec![None; timestamps_sec.len()];

    if worker_count <= 1 {
        let mut cdp = match ChromiumCdpSession::launch(chrome, w, h, temp_dir) {
            Ok(session) => Some(session),
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "persistent CDP Chromium session unavailable for batch preview; falling back to CLI"
                );
                None
            }
        };
        for job in &clip_jobs {
            match render_batch_overlay_clip_job(&ctx, cdp.as_mut(), job) {
                Ok(rendered) => {
                    for (ts_idx, clip_idx, png_path) in rendered {
                        per_ts_layers[ts_idx].push((clip_idx, png_path));
                    }
                }
                Err(err) => {
                    cdp = None;
                    let msg = err.to_string();
                    for &(ts_idx, _, _) in &job.samples {
                        if per_ts_errors[ts_idx].is_none() {
                            per_ts_errors[ts_idx] = Some(msg.clone());
                        }
                    }
                }
            }
        }
    } else {
        let queue: Mutex<VecDeque<BatchOverlayClipJob<'_>>> = Mutex::new(clip_jobs.into());
        let collected_layers: Mutex<Vec<(usize, usize, PathBuf)>> = Mutex::new(Vec::new());
        let collected_errors: Mutex<Vec<(usize, String)>> = Mutex::new(Vec::new());

        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                let ctx_ref = &ctx;
                let queue_ref = &queue;
                let layers_ref = &collected_layers;
                let errors_ref = &collected_errors;
                scope.spawn(move || {
                    let mut cdp = match ChromiumCdpSession::launch(
                        ctx_ref.chrome,
                        ctx_ref.canvas_w,
                        ctx_ref.canvas_h,
                        ctx_ref.temp_dir,
                    ) {
                        Ok(session) => Some(session),
                        Err(err) => {
                            tracing::warn!(
                                error = %err,
                                "persistent CDP Chromium worker unavailable for batch preview; falling back to CLI"
                            );
                            None
                        }
                    };
                    loop {
                        let next_job = queue_ref.lock().ok().and_then(|mut q| q.pop_front());
                        let Some(job) = next_job else {
                            break;
                        };
                        match render_batch_overlay_clip_job(ctx_ref, cdp.as_mut(), &job) {
                            Ok(rendered) => {
                                if let Ok(mut guard) = layers_ref.lock() {
                                    guard.extend(rendered);
                                }
                            }
                            Err(err) => {
                                cdp = None;
                                let msg = err.to_string();
                                if let Ok(mut guard) = errors_ref.lock() {
                                    for &(ts_idx, _, _) in &job.samples {
                                        guard.push((ts_idx, msg.clone()));
                                    }
                                }
                            }
                        }
                    }
                });
            }
        });

        for (ts_idx, clip_idx, png_path) in collected_layers.into_inner().unwrap_or_default() {
            per_ts_layers[ts_idx].push((clip_idx, png_path));
        }
        for (ts_idx, msg) in collected_errors.into_inner().unwrap_or_default() {
            if per_ts_errors[ts_idx].is_none() {
                per_ts_errors[ts_idx] = Some(msg);
            }
        }
    }

    let mut out = Vec::with_capacity(timestamps_sec.len());
    for ((valid, err_opt), mut layers) in
        valid_mask.into_iter().zip(per_ts_errors).zip(per_ts_layers)
    {
        if !valid {
            out.push(Err(MediaError::ParseError(
                "time_sec must be finite and >= 0".to_string(),
            )));
        } else if let Some(msg) = err_opt {
            out.push(Err(MediaError::ProcessFailed(msg)));
        } else {
            layers.sort_by_key(|(clip_idx, _)| *clip_idx);
            out.push(Ok(layers.into_iter().map(|(_, p)| p).collect()));
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// F3 & F4: Deterministic Chromium CDP DOM, Safe-Zone, Craft, Motion & WCAG Audit
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GfxDomAuditFinding {
    pub code: String,
    pub severity: QaSeverity,
    pub timestamp_sec: f64,
    pub selector: String,
    pub message: String,
    pub fix_hint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_ratio: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GfxDomAuditReport {
    pub sample_times_sec: Vec<f64>,
    pub findings: Vec<GfxDomAuditFinding>,
    pub first_frame_ink_ratio: f64,
    pub static_span_sec: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipGfxDomAudit {
    pub clip_id: String,
    pub clip_label: String,
    pub clip_start_sec: f64,
    pub report: GfxDomAuditReport,
}

#[derive(Debug, Clone, Deserialize)]
struct JsRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[derive(Debug, Clone, Deserialize)]
struct JsInstantFinding {
    code: String,
    severity: String,
    selector: String,
    message: String,
    fix_hint: String,
}

#[derive(Debug, Clone, Deserialize)]
struct JsReadableBlock {
    selector: String,
    text: String,
    words: usize,
    visible: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct JsRotatingBox {
    selector: String,
    cx: f64,
    cy: f64,
    angle_deg: f64,
    long_side: f64,
}

#[derive(Debug, Clone, Deserialize)]
struct JsSvgPointer {
    #[serde(default)]
    svg_key: String,
    selector: String,
    ax: f64,
    ay: f64,
    bx: f64,
    by: f64,
    angle_deg: f64,
    len: f64,
}

#[derive(Debug, Clone, Deserialize)]
struct JsSvgHub {
    #[serde(default)]
    svg_key: String,
    hx: f64,
    hy: f64,
}

#[derive(Debug, Clone, Deserialize)]
struct JsContrastCandidate {
    selector: String,
    text: String,
    fg_rgba: [u8; 4],
    stroke_rgba: Option<[u8; 4]>,
    font_px: f64,
    font_weight: u32,
    bbox: JsRect,
    css_bg_rgb: Option<[u8; 3]>,
}

#[derive(Debug, Clone, Deserialize)]
struct JsAuditSample {
    inner_w: f64,
    inner_h: f64,
    painted: bool,
    ink_ratio: f64,
    quantized_sig: String,
    raw_sig: String,
    anim_pending: bool,
    instant_findings: Vec<JsInstantFinding>,
    readable_blocks: Vec<JsReadableBlock>,
    rotating_boxes: Vec<JsRotatingBox>,
    svg_pointers: Vec<JsSvgPointer>,
    svg_hubs: Vec<JsSvgHub>,
    contrast_candidates: Vec<JsContrastCandidate>,
}

const GFX_AUDIT_PROBE_JS: &str = r##"(function() {
  if (window.__solarisAuditInstalled) return true;
  window.__solarisAuditInstalled = true;
  window.__solarisContrastRestores = [];

  function clamp01(v) { return Math.max(0, Math.min(1, v)); }

  function parseCssColor(raw) {
    if (!raw || typeof raw !== 'string') return null;
    const s = raw.trim().toLowerCase();
    if (s === 'transparent') return [0, 0, 0, 0];
    let m = s.match(/^rgba?\(\s*([\d.]+)\s*[,\s]\s*([\d.]+)\s*[,\s]\s*([\d.]+)(?:\s*[,/]\s*([\d.]+%?))?\s*\)$/);
    if (m) {
      let a = 1;
      if (m[4] !== undefined) {
        a = m[4].endsWith('%') ? parseFloat(m[4]) / 100 : parseFloat(m[4]);
      }
      return [
        Math.round(Math.max(0, Math.min(255, parseFloat(m[1])))),
        Math.round(Math.max(0, Math.min(255, parseFloat(m[2])))),
        Math.round(Math.max(0, Math.min(255, parseFloat(m[3])))),
        Math.round(clamp01(isFinite(a) ? a : 1) * 255)
      ];
    }
    return null;
  }

  function uniqueSelectorFor(el) {
    if (!el || el.nodeType !== 1) return 'body';
    if (el === document.body) return 'body';
    if (el.id) {
      const esc = '#' + (window.CSS && CSS.escape ? CSS.escape(el.id) : el.id);
      try { if (document.querySelectorAll(esc).length === 1) return esc; } catch (_) {}
    }
    const tag = el.tagName.toLowerCase();
    for (const attr of ['data-layout-name', 'data-composition-id', 'data-start']) {
      const val = el.getAttribute(attr);
      if (val !== null && val !== '') {
        const sel = tag + '[' + attr + '="' + val.replace(/"/g, '\\"') + '"]';
        try { if (document.querySelectorAll(sel).length === 1) return sel; } catch (_) {}
      }
    }
    if (el.classList && el.classList.length > 0) {
      const cls = Array.from(el.classList).slice(0, 2).map(c => '.' + (window.CSS && CSS.escape ? CSS.escape(c) : c)).join('');
      const sel = tag + cls;
      try { if (document.querySelectorAll(sel).length === 1) return sel; } catch (_) {}
    }
    const parent = el.parentElement;
    if (!parent || parent === document.documentElement) return tag;
    let idx = 1;
    let sib = el.previousElementSibling;
    while (sib) {
      if (sib.tagName === el.tagName) idx++;
      sib = sib.previousElementSibling;
    }
    return uniqueSelectorFor(parent) + ' > ' + tag + ':nth-of-type(' + idx + ')';
  }

  function opacityChain(el) {
    let op = 1;
    let cur = el;
    while (cur && cur.nodeType === 1) {
      const cs = getComputedStyle(cur);
      if (cs.display === 'none' || cs.visibility === 'hidden' || cs.visibility === 'collapse') return 0;
      const v = parseFloat(cs.opacity);
      if (isFinite(v)) op *= v;
      if (op <= 0.005) return 0;
      cur = cur.parentElement;
    }
    return op;
  }

  function isClippedAway(el, rect) {
    const cs = getComputedStyle(el);
    if (!cs.clipPath || cs.clipPath === 'none') return false;
    const xs = [0.1, 0.3, 0.5, 0.7, 0.9];
    const ys = [0.25, 0.5, 0.75];
    for (const fx of xs) {
      for (const fy of ys) {
        const px = rect.left + rect.width * fx;
        const py = rect.top + rect.height * fy;
        const hits = document.elementsFromPoint(px, py);
        if (hits.some(h => h === el || el.contains(h) || h.contains(el))) return false;
      }
    }
    return true;
  }

  function isIgnored(el) {
    if (!el || el.nodeType !== 1) return true;
    const tag = el.tagName;
    if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'TEMPLATE' || tag === 'NOSCRIPT' || tag === 'META' || tag === 'LINK' || tag === 'HEAD') return true;
    return !!el.closest('[data-layout-ignore]');
  }

  function directText(el) {
    let txt = '';
    for (const n of el.childNodes) {
      if (n.nodeType === 3) txt += n.nodeValue || '';
    }
    return txt.replace(/\s+/g, ' ').trim();
  }

  function textLineRects(el) {
    const rects = [];
    for (const n of el.childNodes) {
      if (n.nodeType !== 3 || !(n.nodeValue || '').trim()) continue;
      const r = document.createRange();
      r.selectNodeContents(n);
      for (const cr of r.getClientRects()) {
        if (cr.width > 0.5 && cr.height > 0.5) {
          rects.push({ left: cr.left, top: cr.top, right: cr.right, bottom: cr.bottom, width: cr.width, height: cr.height });
        }
      }
    }
    return rects;
  }

  function unionRect(rects) {
    if (!rects.length) return null;
    let l = Infinity, t = Infinity, r = -Infinity, b = -Infinity;
    for (const x of rects) {
      if (x.left < l) l = x.left;
      if (x.top < t) t = x.top;
      if (x.right > r) r = x.right;
      if (x.bottom > b) b = x.bottom;
    }
    return { left: l, top: t, right: r, bottom: b, width: Math.max(0, r - l), height: Math.max(0, b - t) };
  }

  function effectiveScale(el) {
    let s = 1;
    let cur = el;
    while (cur && cur.nodeType === 1 && cur !== document.documentElement) {
      const tf = getComputedStyle(cur).transform;
      if (tf && tf !== 'none') {
        try {
          const m = new DOMMatrix(tf);
          const det = Math.abs(m.a * m.d - m.b * m.c);
          if (det > 0) s *= Math.sqrt(det);
        } catch (_) {}
      }
      cur = cur.parentElement;
    }
    if (el instanceof SVGElement && typeof el.getScreenCTM === 'function') {
      try {
        const ctm = el.getScreenCTM();
        if (ctm) {
          const det = Math.abs(ctm.a * ctm.d - ctm.b * ctm.c);
          if (det > 0) return Math.sqrt(det);
        }
      } catch (_) {}
    }
    return s;
  }

  function matrixAngleDeg(el) {
    const tf = getComputedStyle(el).transform;
    if (tf && tf !== 'none') {
      try {
        const m = new DOMMatrix(tf);
        return Math.atan2(m.b, m.a) * 180 / Math.PI;
      } catch (_) {}
    }
    return 0;
  }

  function clipsOverflow(cs) {
    return (cs.overflowX && cs.overflowX !== 'visible' && cs.overflowX !== 'clip') ||
           (cs.overflowY && cs.overflowY !== 'visible' && cs.overflowY !== 'clip') ||
           cs.overflowX === 'clip' || cs.overflowY === 'clip' ||
           cs.overflowX === 'hidden' || cs.overflowY === 'hidden';
  }

  function nearestConstraint(el, rootRect) {
    let cur = el.parentElement;
    while (cur && cur !== document.documentElement && cur !== document.body) {
      const cs = getComputedStyle(cur);
      const r = cur.getBoundingClientRect();
      const hasBox = clipsOverflow(cs) ||
        (parseCssColor(cs.backgroundColor) || [0,0,0,0])[3] > 12 ||
        parseFloat(cs.borderTopWidth) > 0 || parseFloat(cs.borderLeftWidth) > 0 ||
        (cs.backgroundImage && cs.backgroundImage !== 'none');
      if (hasBox && r.width > 1 && r.height > 1 && !(r.width >= rootRect.width * 0.96 && r.height >= rootRect.height * 0.96)) {
        return { el: cur, rect: r, clips: clipsOverflow(cs), selector: uniqueSelectorFor(cur) };
      }
      cur = cur.parentElement;
    }
    return null;
  }

  function sharedFlexOrGridFlow(a, b) {
    const ca = getComputedStyle(a);
    const cb = getComputedStyle(b);
    if (ca.position === 'absolute' || ca.position === 'fixed' || cb.position === 'absolute' || cb.position === 'fixed') return false;
    let pa = a.parentElement;
    while (pa && pa !== document.body) {
      if (pa.contains(b)) {
        const pd = getComputedStyle(pa).display || '';
        return pd.includes('flex') || pd.includes('grid');
      }
      pa = pa.parentElement;
    }
    return false;
  }

  function countWords(text) {
    const matches = text.match(/[\p{L}\p{N}%$]+/gu);
    return matches ? matches.length : 0;
  }

  function computeSolidCssBg(el, allRects) {
    // Fast-path only when element or ancestor has opaque backgroundColor, no gradients/filters/opacity<1,
    // and no intersecting sibling covers it.
    let bg = null;
    let cur = el;
    while (cur && cur.nodeType === 1) {
      const cs = getComputedStyle(cur);
      if (parseFloat(cs.opacity) < 0.99 || (cs.filter && cs.filter !== 'none') ||
          (cs.backdropFilter && cs.backdropFilter !== 'none') ||
          (cs.mixBlendMode && cs.mixBlendMode !== 'normal') ||
          (cs.backgroundImage && cs.backgroundImage !== 'none')) {
        return null;
      }
      const c = parseCssColor(cs.backgroundColor);
      if (c && c[3] >= 252) {
        bg = [c[0], c[1], c[2]];
        break;
      }
      if (c && c[3] > 5) return null; // semi-transparent needs raster sampling
      cur = cur.parentElement;
    }
    if (!bg) return null;
    const er = el.getBoundingClientRect();
    for (const other of allRects) {
      if (other.el === el || other.el.contains(el) || el.contains(other.el)) continue;
      if (other.rect.left < er.right && other.rect.right > er.left && other.rect.top < er.bottom && other.rect.bottom > er.top) {
        return null; // potential sibling paint overlap; sample raster
      }
    }
    return bg;
  }

  window.__solarisAuditSample = function(ctx) {
    const rootW = window.innerWidth || 540;
    const rootH = window.innerHeight || 960;
    const dpr = window.devicePixelRatio || 1;
    const shortSide = Math.min(rootW, rootH);
    const rootRect = { left: 0, top: 0, right: rootW, bottom: rootH, width: rootW, height: rootH };
    const rootArea = Math.max(1, rootW * rootH);

    const floorPx = Math.round(0.026 * shortSide);
    const readMinH = 15 * (shortSide / 540);
    const safeTop = rootH * 0.06;
    const safeBot = rootH * (ctx.aspect === '9:16' ? 0.88 : 0.92);
    const safeLeft = rootW * 0.05;
    const safeRight = rootW * 0.95;

    const allEls = Array.from(document.body.querySelectorAll('*'));
    const instant_findings = [];
    if (Array.isArray(window.__solarisScriptErrors) && window.__solarisScriptErrors.length > 0) {
      instant_findings.push({
        code: 'script_runtime_error',
        severity: 'issue',
        selector: 'script',
        message: `Inline GFX script threw a runtime error: ${String(window.__solarisScriptErrors[0]).slice(0, 120)}`,
        fix_hint: 'Fix the JavaScript syntax/runtime error inside <script> so animations execute cleanly.'
      });
    }
    const readable_blocks = [];
    const rotating_boxes = [];
    const svg_pointers = [];
    const svg_hubs = [];
    const contrast_candidates = [];
    const textItems = [];
    const visiblePaintedRects = [];
    const safeZoneFlagged = new Set();
    const captionZoneFlagged = new Set();
    function hasFlaggedAncestor(node, set) {
      for (let p = node.parentElement; p; p = p.parentElement) {
        if (set.has(p)) return true;
      }
      return false;
    }

    let painted = false;
    let inkArea = 0;
    const quantParts = [];
    const rawParts = [];

    // Also inspect direct text nodes on document.body itself if any
    const inspectEls = [document.body, ...allEls];

    for (const el of inspectEls) {
      if (isIgnored(el)) continue;
      const cs = getComputedStyle(el);
      const op = opacityChain(el);
      const rect = el.getBoundingClientRect();
      if (rect.width <= 0.5 || rect.height <= 0.5) continue;
      const isFullWrapper = rect.width >= rootW * 0.92 && rect.height >= rootH * 0.92;
      const clipped = op > 0.01 ? isClippedAway(el, rect) : true;
      const visible = op >= 0.2 && !clipped;

      const sel = uniqueSelectorFor(el);
      const txt = directText(el);
      const lRects = txt ? textLineRects(el) : [];
      const uTextRect = unionRect(lRects);

      if (visible) {
        visiblePaintedRects.push({ el, rect });
        if (txt && uTextRect && uTextRect.width > 0.5 && uTextRect.height > 0.5) {
          painted = true;
          const cw = Math.max(0, Math.min(rootW, uTextRect.right) - Math.max(0, uTextRect.left));
          const ch = Math.max(0, Math.min(rootH, uTextRect.bottom) - Math.max(0, uTextRect.top));
          inkArea += cw * ch;
        } else if (['IMG', 'SVG', 'CANVAS', 'VIDEO'].includes(el.tagName.toUpperCase()) &&
                   rect.width >= 4 && rect.height >= 4 &&
                   rect.right > 0 && rect.left < rootW && rect.bottom > 0 && rect.top < rootH) {
          // For full-bleed SVG grids/backdrops, require at least one painted shape/path/circle
          if (el.tagName.toUpperCase() === 'SVG') {
            if (el.querySelector('path,circle,rect,line,polygon,polyline,ellipse,text')) {
              painted = true;
              if (!isFullWrapper) inkArea += Math.min(rootArea, rect.width * rect.height);
            }
          } else {
            painted = true;
            if (!isFullWrapper) inkArea += Math.min(rootArea, rect.width * rect.height);
          }
        } else if (!isFullWrapper) {
          const bgc = parseCssColor(cs.backgroundColor);
          if ((bgc && bgc[3] > 20) || (cs.backgroundImage && cs.backgroundImage !== 'none')) {
            const cw = Math.max(0, Math.min(rootW, rect.right) - Math.max(0, rect.left));
            const ch = Math.max(0, Math.min(rootH, rect.bottom) - Math.max(0, rect.top));
            inkArea += cw * ch * 0.5;
          }
        }
      }

      // Signature parts for dead_stretch / sweep_static
      if (el !== document.body && op > 0.01 && !el.closest('[data-hold]')) {
        const qx = Math.round(rect.left / 2) * 2;
        const qy = Math.round(rect.top / 2) * 2;
        const qw = Math.round(rect.width / 2) * 2;
        const qh = Math.round(rect.height / 2) * 2;
        const qop = Math.round(op * 12) / 12;
        const svgTf = el instanceof SVGElement ? (el.getAttribute('transform') || '') : '';
        const svgDash = el instanceof SVGElement ? (el.getAttribute('stroke-dashoffset') || '') : '';
        const extra = (cs.clipPath || '') + ':' + (cs.filter || '') + ':' + (cs.fill || '') + ':' + svgTf + ':' + svgDash;
        quantParts.push(sel + ':' + qx + ',' + qy + ',' + qw + ',' + qh + '@' + qop + ':' + cs.color + ':' + cs.backgroundColor + ':' + (cs.strokeDashoffset || '') + ':' + extra);
        rawParts.push(sel + ':' + rect.left.toFixed(1) + ',' + rect.top.toFixed(1) + ',' + rect.width.toFixed(1) + ',' + rect.height.toFixed(1) + '@' + op.toFixed(2) + ':' + cs.transform + ':' + (cs.strokeDashoffset || '') + ':' + extra);
      }

      // 0. Unreplaced {{placeholder}} literals in visible DOM text
      if (op > 0.05 && !clipped && txt) {
        const phMatch = txt.match(/\{\{\s*[a-zA-Z0-9_.-]+\s*\}\}/);
        if (phMatch) {
          instant_findings.push({
            code: 'unreplaced_placeholder',
            severity: 'issue',
            selector: sel,
            message: `Visible element still contains literal template token (${phMatch[0]}).`,
            fix_hint: 'Provide matching props keys or replace {{placeholder}} with concrete text in inline_html.'
          });
        }
      }

      // 1. Clipped text inside overflow box
      if (visible && txt && el !== document.body && clipsOverflow(cs)) {
        const ow = el.scrollWidth - el.clientWidth;
        const oh = el.scrollHeight - el.clientHeight;
        if (ow > 3 || oh > 3) {
          const maxOv = Math.round(Math.max(ow, oh));
          instant_findings.push({
            code: 'clipped_text',
            severity: 'issue',
            selector: sel,
            message: `Text "${txt.slice(0, 40)}" inside ${sel} is clipped by ${maxOv}px.`,
            fix_hint: `Increase dimensions of ${sel}, remove overflow:hidden, or reduce font-size/text length.`
          });
        }
      }

      // 2. Canvas overflow & text_box_overflow
      if (visible && txt && uTextRect) {
        if (!el.closest('[data-layout-allow-overflow]')) {
          const edges = [];
          let maxEx = 0;
          if (uTextRect.left < -3) { edges.push('left'); maxEx = Math.max(maxEx, -uTextRect.left); }
          if (uTextRect.right > rootW + 3) { edges.push('right'); maxEx = Math.max(maxEx, uTextRect.right - rootW); }
          if (uTextRect.top < -3) { edges.push('top'); maxEx = Math.max(maxEx, -uTextRect.top); }
          if (uTextRect.bottom > rootH + 3) { edges.push('bottom'); maxEx = Math.max(maxEx, uTextRect.bottom - rootH); }
          if (edges.length > 0) {
            instant_findings.push({
              code: 'canvas_overflow',
              severity: 'issue',
              selector: sel,
              message: `Text "${txt.slice(0, 40)}" overflows canvas (${edges.join('/')} by ${Math.round(maxEx)}px).`,
              fix_hint: `Move ${sel} inward, add horizontal padding, reduce font-size, or wrap lines.`
            });
          }
        }

        const constraint = nearestConstraint(el, rootRect);
        if (constraint) {
          const fPx = parseFloat(cs.fontSize || '16');
          const vTol = constraint.clips ? 2.5 : Math.max(2.5, fPx * 0.25);
          const cr = constraint.rect;
          const exH = Math.max(cr.left - uTextRect.left, uTextRect.right - cr.right);
          const exV = Math.max(cr.top - uTextRect.top, uTextRect.bottom - cr.bottom);
          if (exH > 2.5 || exV > vTol) {
            const maxPx = Math.round(Math.max(exH, exV));
            instant_findings.push({
              code: 'text_box_overflow',
              severity: 'issue',
              selector: sel,
              message: `Text "${txt.slice(0, 40)}" overflows container ${constraint.selector} by ${maxPx}px.`,
              fix_hint: `Widen/heighten ${constraint.selector}, increase padding, or reduce font-size on ${sel}.`
            });
          }
        }

        // 3. Text below 2.6% short-side floor
        const renderedPx = parseFloat(cs.fontSize || '16') * effectiveScale(el);
        if (renderedPx < floorPx - 0.5) {
          instant_findings.push({
            code: 'text_below_floor',
            severity: 'warning',
            selector: sel,
            message: `Text "${txt.slice(0, 40)}" renders at ${renderedPx.toFixed(1)}px CSS (${(renderedPx * dpr).toFixed(0)}px phys), below ${floorPx}px CSS floor.`,
            fix_hint: `Increase font-size on ${sel} to at least ${floorPx}px CSS.`
          });
        }

        // 4. Readable block for line_unread
        const words = countWords(txt);
        if (words > 0 && uTextRect.height >= readMinH && op >= 0.5) {
          readable_blocks.push({ selector: sel, text: txt.slice(0, 60), words, visible: true });
        }

        // 5. Overlap tracking candidate
        const col = parseCssColor(cs.color);
        if ((!col || col[3] >= 89) && !el.closest('[data-layout-allow-overlap]') && uTextRect.width > 1 && uTextRect.height > 1) {
          textItems.push({ el, sel, txt, rect: uTextRect, lRects });
        }

        // 6. Contrast candidate (only on primary contrast frames)
        if (ctx.collectContrast && op > 0.05 && rect.width >= 8 && rect.height >= 8) {
          const isSvgText = el instanceof SVGElement;
          const fgRaw = isSvgText ? cs.fill : (cs.webkitTextFillColor || cs.color);
          const fg = parseCssColor(fgRaw);
          if (fg && fg[3] > 3) {
            const strokeW = parseFloat(cs.webkitTextStrokeWidth || '0');
            const strokeRgba = strokeW > 0.5 ? parseCssColor(cs.webkitTextStrokeColor) : null;
            const fw = parseInt(cs.fontWeight || '400', 10) || 400;
            const b = uTextRect;
            if (b.right > 2 && b.left < rootW - 2 && b.bottom > 2 && b.top < rootH - 2) {
              contrast_candidates.push({
                selector: sel,
                text: txt.slice(0, 48),
                fg_rgba: fg,
                stroke_rgba: strokeRgba,
                font_px: renderedPx,
                font_weight: fw,
                bbox: {
                  x: Math.max(0, b.left),
                  y: Math.max(0, b.top),
                  w: Math.max(2, Math.min(rootW, b.right) - Math.max(0, b.left)),
                  h: Math.max(2, Math.min(rootH, b.bottom) - Math.max(0, b.top))
                },
                css_bg_rgb: null // resolved below once visiblePaintedRects is populated
              });
            }
          }
        }
      }

      // 7. Safe zone & T1 caption-band collision (foreground non-full-canvas elements)
      if (visible && !isFullWrapper && el !== document.body) {
        const isForeground = !!txt || ['IMG', 'CANVAS', 'VIDEO'].includes(el.tagName) ||
          ((parseCssColor(cs.backgroundColor) || [0,0,0,0])[3] > 30 && rect.width < rootW * 0.90 && rect.height < rootH * 0.90);
        if (isForeground) {
          const checkRect = uTextRect || rect;
          if (!el.closest('[data-layout-allow-safe-zone]') && !hasFlaggedAncestor(el, safeZoneFlagged)) {
            const badEdges = [];
            if (checkRect.left < safeLeft - 1) badEdges.push('left');
            if (checkRect.right > safeRight + 1) badEdges.push('right');
            if (checkRect.top < safeTop - 1) badEdges.push('top');
            if (checkRect.bottom > safeBot + 1) badEdges.push('bottom');
            if (badEdges.length > 0) {
              safeZoneFlagged.add(el);
              instant_findings.push({
                code: 'outside_safe_zone',
                severity: 'warning',
                selector: sel,
                message: `Foreground element ${sel} crosses safe margin (${badEdges.join('/')} edge).`,
                fix_hint: `Move ${sel} inside 6vh..88vh and >= 5vw horizontal margins.`
              });
            }
          }
          const captionBands = Array.isArray(ctx.captionBandFracs) && ctx.captionBandFracs.length > 0
            ? ctx.captionBandFracs
            : (ctx.captionBandFrac ? [ctx.captionBandFrac] : []);
          if (captionBands.length > 0 && !el.closest('[data-layout-allow-caption-zone]') && !hasFlaggedAncestor(el, captionZoneFlagged)) {
            for (const band of captionBands) {
              if (!Array.isArray(band) || band.length < 2) continue;
              const zy0 = band[0] * rootH;
              const zy1 = band[1] * rootH;
              if (checkRect.bottom > zy0 + 2 && checkRect.top < zy1 - 2 && checkRect.height < rootH * 0.85) {
                captionZoneFlagged.add(el);
                instant_findings.push({
                  code: 'caption_zone_collision',
                  severity: 'issue',
                  selector: sel,
                  message: `Foreground ${sel} enters active caption band (${Math.round(band[0]*100)}vh..${Math.round(band[1]*100)}vh).`,
                  fix_hint: `Keep foreground clear of ${Math.round(band[0]*100)}vh..${Math.round(band[1]*100)}vh or offset floating overlay via timeline.set_transform.`
                });
                break;
              }
            }
          }
        }
      }

      // 8. Rotation tracking (DOM boxes + SVG elongated pointers + static hubs)
      if (visible && el !== document.body) {
        const area = rect.width * rect.height;
        const longSide = Math.max(rect.width, rect.height);
        const shortElem = Math.min(rect.width, rect.height);
        if (area >= 2500 / (dpr * dpr)) {
          rotating_boxes.push({
            selector: sel,
            cx: rect.left + rect.width * 0.5,
            cy: rect.top + rect.height * 0.5,
            angle_deg: matrixAngleDeg(el),
            long_side: longSide
          });
        }
        if (el instanceof SVGElement) {
          const tag = el.tagName.toLowerCase();
          const svgRoot = el.ownerSVGElement || el;
          const svgKey = uniqueSelectorFor(svgRoot);
          if (tag === 'circle') {
            svg_hubs.push({ svg_key: svgKey, hx: rect.left + rect.width * 0.5, hy: rect.top + rect.height * 0.5 });
          } else if (['path', 'polygon', 'line', 'rect', 'polyline', 'g'].includes(tag) &&
                     shortElem > 0.5 && longSide / shortElem >= 2.5 && longSide >= 40 / dpr) {
            try {
              const bb = el.getBBox();
              const ctm = el.getScreenCTM();
              if (ctm && bb && (bb.width > 1 || bb.height > 1)) {
                const horiz = bb.width >= bb.height;
                const pA = new DOMPoint(horiz ? bb.x : bb.x + bb.width * 0.5, horiz ? bb.y + bb.height * 0.5 : bb.y).matrixTransform(ctm);
                const pB = new DOMPoint(horiz ? bb.x + bb.width : bb.x + bb.width * 0.5, horiz ? bb.y + bb.height * 0.5 : bb.y + bb.height).matrixTransform(ctm);
                const dx = pB.x - pA.x;
                const dy = pB.y - pA.y;
                const len = Math.hypot(dx, dy);
                if (len >= 20 / dpr) {
                  svg_pointers.push({
                    svg_key: svgKey,
                    selector: sel,
                    ax: pA.x, ay: pA.y,
                    bx: pB.x, by: pB.y,
                    angle_deg: Math.atan2(dy, dx) * 180 / Math.PI,
                    len
                  });
                }
              }
            } catch (_) {}
          }
        }
      }
    }

    // Populate css_bg_rgb fast-path on contrast candidates
    if (ctx.collectContrast && contrast_candidates.length > 0) {
      for (const cand of contrast_candidates) {
        try {
          const el = document.querySelector(cand.selector);
          if (el) cand.css_bg_rgb = computeSolidCssBg(el, visiblePaintedRects);
        } catch (_) {}
      }
    }

    // Pairwise DOM overlap check
    for (let i = 0; i < textItems.length; i++) {
      for (let j = i + 1; j < textItems.length; j++) {
        const a = textItems[i];
        const b = textItems[j];
        if (a.el.contains(b.el) || b.el.contains(a.el)) continue;
        if (sharedFlexOrGridFlow(a.el, b.el)) continue;
        const ix = Math.max(0, Math.min(a.rect.right, b.rect.right) - Math.max(a.rect.left, b.rect.left));
        const iy = Math.max(0, Math.min(a.rect.bottom, b.rect.bottom) - Math.max(a.rect.top, b.rect.top));
        if (ix <= 1 || iy <= 1) continue;
        const interArea = ix * iy;
        const minArea = Math.min(a.rect.width * a.rect.height, b.rect.width * b.rect.height);
        if (minArea > 0 && interArea > minArea * 0.20) {
          // Verify line-level overlap too
          let lineOverlap = false;
          for (const la of a.lRects) {
            for (const lb of b.lRects) {
              const lix = Math.max(0, Math.min(la.right, lb.right) - Math.max(la.left, lb.left));
              const liy = Math.max(0, Math.min(la.bottom, lb.bottom) - Math.max(la.top, lb.top));
              const lMin = Math.min(la.width * la.height, lb.width * lb.height);
              if (lMin > 0 && lix * liy > lMin * 0.20) { lineOverlap = true; break; }
            }
            if (lineOverlap) break;
          }
          if (lineOverlap) {
            const pairKey = a.sel < b.sel ? a.sel + ' || ' + b.sel : b.sel + ' || ' + a.sel;
            instant_findings.push({
              code: 'dom_overlap',
              severity: 'issue',
              selector: pairKey,
              message: `Text "${a.txt.slice(0, 28)}" (${a.sel}) overlaps "${b.txt.slice(0, 28)}" (${b.sel}).`,
              fix_hint: `Separate ${a.sel} and ${b.sel} into distinct Grid/Flex rows or adjust spacing/offsets.`
            });
          }
        }
      }
    }

    let anim_pending = false;
    try {
      if (typeof document.getAnimations === 'function') {
        for (const anim of document.getAnimations()) {
          if (anim.playState === 'running' || anim.playState === 'paused') {
            anim_pending = true; break;
          }
        }
      }
      if (!anim_pending && window.gsap && window.gsap.globalTimeline && window.gsap.globalTimeline.totalDuration() > 0.05) {
        anim_pending = true;
      }
    } catch (_) {}

    return {
      inner_w: rootW,
      inner_h: rootH,
      painted: painted,
      ink_ratio: Math.max(0, Math.min(1, inkArea / rootArea)),
      quantized_sig: quantParts.join('|'),
      raw_sig: rawParts.join('|'),
      anim_pending: anim_pending,
      instant_findings: instant_findings,
      readable_blocks: readable_blocks,
      rotating_boxes: rotating_boxes,
      svg_pointers: svg_pointers,
      svg_hubs: svg_hubs,
      contrast_candidates: contrast_candidates
    };
  };

  window.__solarisContrastPrepare = function(selectors) {
    window.__solarisContrastRestore();
    for (const sel of selectors) {
      let el = null;
      try { el = document.querySelector(sel); } catch (_) {}
      if (!el) continue;
      const saved = {
        el: el,
        color: el.style.getPropertyValue('color'),
        colorP: el.style.getPropertyPriority('color'),
        webkit: el.style.getPropertyValue('-webkit-text-fill-color'),
        webkitP: el.style.getPropertyPriority('-webkit-text-fill-color'),
        shadow: el.style.getPropertyValue('text-shadow'),
        shadowP: el.style.getPropertyPriority('text-shadow'),
        fill: el.style.getPropertyValue('fill'),
        fillP: el.style.getPropertyPriority('fill'),
        stroke: el.style.getPropertyValue('stroke'),
        strokeP: el.style.getPropertyPriority('stroke'),
        trans: el.style.getPropertyValue('transition'),
        transP: el.style.getPropertyPriority('transition')
      };
      window.__solarisContrastRestores.push(saved);
      el.style.setProperty('transition', 'none', 'important');
      el.style.setProperty('color', 'transparent', 'important');
      el.style.setProperty('-webkit-text-fill-color', 'transparent', 'important');
      el.style.setProperty('text-shadow', 'none', 'important');
      if (el instanceof SVGElement) {
        el.style.setProperty('fill', 'transparent', 'important');
        el.style.setProperty('stroke', 'transparent', 'important');
      }
    }
    void document.body.offsetHeight;
    return true;
  };

  window.__solarisContrastRestore = function() {
    const list = window.__solarisContrastRestores || [];
    for (let i = list.length - 1; i >= 0; i--) {
      const s = list[i];
      const restore = (prop, val, prio) => {
        if (val) s.el.style.setProperty(prop, val, prio);
        else s.el.style.removeProperty(prop);
      };
      restore('color', s.color, s.colorP);
      restore('-webkit-text-fill-color', s.webkit, s.webkitP);
      restore('text-shadow', s.shadow, s.shadowP);
      restore('fill', s.fill, s.fillP);
      restore('stroke', s.stroke, s.strokeP);
      restore('transition', s.trans, s.transP);
    }
    window.__solarisContrastRestores = [];
    void document.body.offsetHeight;
    return true;
  };
  return true;
})();"##;

fn parse_hex_rgb_or_default(hex: &str, default: [u8; 3]) -> [u8; 3] {
    let trimmed = hex.trim().trim_start_matches('#');
    if trimmed.len() >= 6
        && let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&trimmed[0..2], 16),
            u8::from_str_radix(&trimmed[2..4], 16),
            u8::from_str_radix(&trimmed[4..6], 16),
        )
    {
        return [r, g, b];
    }
    default
}

fn srgb_relative_luminance(rgb: [u8; 3]) -> f64 {
    let lin = |c: u8| -> f64 {
        let s = f64::from(c) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(rgb[0]) + 0.7152 * lin(rgb[1]) + 0.0722 * lin(rgb[2])
}

pub fn wcag_contrast_ratio(fg: [u8; 3], bg: [u8; 3]) -> f64 {
    let l1 = srgb_relative_luminance(fg);
    let l2 = srgb_relative_luminance(bg);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

fn composite_over_rgb(fg_rgba: [u8; 4], bg_rgb: [u8; 3]) -> [u8; 3] {
    let a = f64::from(fg_rgba[3]) / 255.0;
    let inv = 1.0 - a;
    [
        (f64::from(fg_rgba[0]) * a + f64::from(bg_rgb[0]) * inv)
            .round()
            .clamp(0.0, 255.0) as u8,
        (f64::from(fg_rgba[1]) * a + f64::from(bg_rgb[1]) * inv)
            .round()
            .clamp(0.0, 255.0) as u8,
        (f64::from(fg_rgba[2]) * a + f64::from(bg_rgb[2]) * inv)
            .round()
            .clamp(0.0, 255.0) as u8,
    ]
}

pub fn suggest_compliant_foreground_color(fg: [u8; 3], bg: [u8; 3], required_ratio: f64) -> String {
    if wcag_contrast_ratio(fg, bg) >= required_ratio {
        return format!("#{:02X}{:02X}{:02X}", fg[0], fg[1], fg[2]);
    }
    let white = [255u8, 255, 255];
    let black = [0u8, 0, 0];
    let target = if wcag_contrast_ratio(white, bg) >= wcag_contrast_ratio(black, bg) {
        white
    } else {
        black
    };
    for step in 1..=255 {
        let amt = f64::from(step) / 255.0;
        let cand = [
            (f64::from(fg[0]) + (f64::from(target[0]) - f64::from(fg[0])) * amt)
                .round()
                .clamp(0.0, 255.0) as u8,
            (f64::from(fg[1]) + (f64::from(target[1]) - f64::from(fg[1])) * amt)
                .round()
                .clamp(0.0, 255.0) as u8,
            (f64::from(fg[2]) + (f64::from(target[2]) - f64::from(fg[2])) * amt)
                .round()
                .clamp(0.0, 255.0) as u8,
        ];
        if wcag_contrast_ratio(cand, bg) >= required_ratio {
            return format!("#{:02X}{:02X}{:02X}", cand[0], cand[1], cand[2]);
        }
    }
    format!("#{:02X}{:02X}{:02X}", target[0], target[1], target[2])
}

fn sample_median_rgba_in_bbox(
    rgba: &[u8],
    img_w: u32,
    img_h: u32,
    css_w: f64,
    css_h: f64,
    bbox: &JsRect,
) -> Option<[u8; 4]> {
    if img_w == 0 || img_h == 0 || css_w <= 0.0 || css_h <= 0.0 {
        return None;
    }
    let sx = f64::from(img_w) / css_w;
    let sy = f64::from(img_h) / css_h;
    let x0 = ((bbox.x * sx).round() as i64 + 1).clamp(0, i64::from(img_w) - 1) as u32;
    let y0 = ((bbox.y * sy).round() as i64 + 1).clamp(0, i64::from(img_h) - 1) as u32;
    let x1 = (((bbox.x + bbox.w) * sx).round() as i64 - 1)
        .clamp(i64::from(x0), i64::from(img_w) - 1) as u32;
    let y1 = (((bbox.y + bbox.h) * sy).round() as i64 - 1)
        .clamp(i64::from(y0), i64::from(img_h) - 1) as u32;

    let step_x = ((x1 - x0) / 10).max(1);
    let step_y = ((y1 - y0) / 5).max(1);

    let mut rs = Vec::new();
    let mut gs = Vec::new();
    let mut bs = Vec::new();
    let mut alphas = Vec::new();
    let mut y = y0;
    while y <= y1 {
        let mut x = x0;
        while x <= x1 {
            let idx = ((y as usize) * (img_w as usize) + (x as usize)) * 4;
            if idx + 3 < rgba.len() {
                rs.push(rgba[idx]);
                gs.push(rgba[idx + 1]);
                bs.push(rgba[idx + 2]);
                alphas.push(rgba[idx + 3]);
            }
            x += step_x;
        }
        y += step_y;
    }
    if rs.is_empty() {
        return None;
    }
    rs.sort_unstable();
    gs.sort_unstable();
    bs.sort_unstable();
    alphas.sort_unstable();
    let mid = rs.len() / 2;
    Some([rs[mid], gs[mid], bs[mid], alphas[mid]])
}

fn kasa_circle_fit(points: &[(f64, f64)]) -> Option<(f64, f64, f64, f64)> {
    if points.len() < 4 {
        return None;
    }
    let n = points.len() as f64;
    let (mut mx, mut my) = (0.0, 0.0);
    for &(x, y) in points {
        mx += x;
        my += y;
    }
    mx /= n;
    my /= n;

    let (mut suu, mut suv, mut svv, mut suuu, mut suvv, mut svvv, mut svuu) =
        (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    for &(x, y) in points {
        let u = x - mx;
        let v = y - my;
        let uu = u * u;
        let vv = v * v;
        suu += uu;
        svv += vv;
        suv += u * v;
        suuu += uu * u;
        svvv += vv * v;
        suvv += u * vv;
        svuu += v * uu;
    }
    let det = suu * svv - suv * suv;
    if det.abs() < 1e-6 {
        return None;
    }
    let rhs1 = 0.5 * (suuu + suvv);
    let rhs2 = 0.5 * (svvv + svuu);
    let uc = (rhs1 * svv - rhs2 * suv) / det;
    let vc = (suu * rhs2 - suv * rhs1) / det;
    let cx = mx + uc;
    let cy = my + vc;
    let r = (uc * uc + vc * vc + (suu + svv) / n).sqrt();
    if !r.is_finite() || r < 1.0 {
        return None;
    }
    let mut sum_sq = 0.0;
    for &(x, y) in points {
        let err = ((x - cx).hypot(y - cy)) - r;
        sum_sq += err * err;
    }
    let rms = (sum_sq / n).sqrt();
    Some((cx, cy, r, rms))
}

fn unwrap_angles_deg(angles: &[f64]) -> Vec<f64> {
    if angles.is_empty() {
        return Vec::new();
    }
    let mut unwrapped = Vec::with_capacity(angles.len());
    let mut cur = angles[0];
    unwrapped.push(cur);
    for &raw in &angles[1..] {
        let mut diff = raw - (cur % 360.0);
        while diff > 180.0 {
            diff -= 360.0;
        }
        while diff < -180.0 {
            diff += 360.0;
        }
        cur += diff;
        unwrapped.push(cur);
    }
    unwrapped
}

fn unwrap_angle_spread_deg(angles: &[f64]) -> f64 {
    if angles.len() < 2 {
        return 0.0;
    }
    let unwrapped = unwrap_angles_deg(angles);
    let min_a = unwrapped.iter().copied().fold(f64::INFINITY, f64::min);
    let max_a = unwrapped.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    max_a - min_a
}

fn count_angle_reversals(angles: &[f64]) -> usize {
    if angles.len() < 3 {
        return 0;
    }
    let unwrapped = unwrap_angles_deg(angles);
    let mut prev_sign = 0i8;
    let mut reversals = 0usize;
    for w in unwrapped.windows(2) {
        let d = w[1] - w[0];
        if d.abs() < 2.0 {
            continue;
        }
        let sign = if d > 0.0 { 1 } else { -1 };
        if prev_sign != 0 && sign != prev_sign {
            reversals += 1;
        }
        prev_sign = sign;
    }
    reversals
}

fn settled_audit_offset(dur: f64) -> f64 {
    if dur >= 1.8 {
        (dur * 0.68).clamp(1.2, dur - 0.45)
    } else if dur >= 1.0 {
        (dur * 0.65).clamp(0.65, dur - 0.25)
    } else {
        dur * 0.60
    }
}

fn clip_html_is_full_canvas(body_html: &str) -> bool {
    let lower = body_html.to_ascii_lowercase();
    if lower.contains("100vw") && (lower.contains("100vh") || lower.contains("100dvh")) {
        return true;
    }
    let has_fixed_full = |block: &str| -> bool {
        let c: String = block.chars().filter(|ch| !ch.is_whitespace()).collect();
        c.contains("position:fixed")
            && (c.contains("inset:0")
                || (c.contains("top:0")
                    && c.contains("left:0")
                    && c.contains("right:0")
                    && c.contains("bottom:0"))
                || (c.contains("width:100%") && c.contains("height:100%")))
    };
    let mut rest = lower.as_str();
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        if let Some(close) = after.find('}') {
            if has_fixed_full(&after[..close]) {
                return true;
            }
            rest = &after[close + 1..];
        } else {
            break;
        }
    }
    for q in ['"', '\''] {
        let needle = format!("style={q}");
        let mut s = lower.as_str();
        while let Some(pos) = s.find(&needle) {
            let after = &s[pos + needle.len()..];
            if let Some(end) = after.find(q) {
                if has_fixed_full(&after[..end]) {
                    return true;
                }
                s = &after[end + 1..];
            } else {
                break;
            }
        }
    }
    false
}

fn build_clip_audit_timestamps(
    duration_sec: f64,
    is_dynamic: bool,
    fast_preflight: bool,
) -> (Vec<f64>, HashSet<usize>) {
    let dur = duration_sec.max(0.0);
    let max_t = (dur - 0.03).max(0.0);
    let primary_raw: Vec<f64> = if is_dynamic && dur > 0.15 {
        vec![
            0.0,
            (dur * 0.2).min(0.35).clamp(0.0, max_t),
            (dur * 0.5).clamp(0.0, max_t),
            settled_audit_offset(dur).clamp(0.0, max_t),
            (dur - 0.15).max(0.0).clamp(0.0, max_t),
        ]
    } else if dur > 0.1 {
        vec![0.0, (dur * 0.5).clamp(0.0, max_t)]
    } else {
        vec![0.0]
    };

    let mut all_times: Vec<(f64, bool)> = primary_raw.into_iter().map(|t| (t, true)).collect();
    if is_dynamic && dur >= 0.4 && !fast_preflight {
        let steps = ((dur / 0.25).ceil() as usize).clamp(4, 24);
        for i in 0..=steps {
            let t = (max_t * (i as f64) / (steps as f64)).clamp(0.0, max_t);
            all_times.push((t, false));
        }
    }
    all_times.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut times: Vec<f64> = Vec::new();
    let mut contrast_indices = HashSet::new();
    for (t, is_primary) in all_times {
        if let Some(last) = times.last().copied()
            && (t - last).abs() < 0.025
        {
            if is_primary {
                contrast_indices.insert(times.len() - 1);
            }
            continue;
        }
        let idx = times.len();
        times.push((t * 1000.0).round() / 1000.0);
        if is_primary {
            contrast_indices.insert(idx);
        }
    }
    (times, contrast_indices)
}

struct WcagEvalContext {
    css_w: f64,
    css_h: f64,
    brand_bg_rgb: [u8; 3],
    has_video_backdrop: bool,
    timestamp_sec: f64,
}

fn evaluate_wcag_for_sample(
    candidates: &[JsContrastCandidate],
    png_rgba: Option<&(u32, u32, Vec<u8>)>,
    ctx: &WcagEvalContext,
) -> Vec<GfxDomAuditFinding> {
    let mut findings = Vec::new();
    for cand in candidates {
        let resolved_bg: Option<([u8; 3], Option<[u8; 3]>)> = if let Some(css_bg) = cand.css_bg_rgb
        {
            Some((css_bg, None))
        } else if let Some((img_w, img_h, rgba)) = png_rgba
            && let Some(med) =
                sample_median_rgba_in_bbox(rgba, *img_w, *img_h, ctx.css_w, ctx.css_h, &cand.bbox)
        {
            if !ctx.has_video_backdrop {
                Some((composite_over_rgb(med, ctx.brand_bg_rgb), None))
            } else if med[3] >= 215 {
                // Opaque/near-opaque card over unknown footage: verify worst-case against black & white
                let over_black = composite_over_rgb(med, [0, 0, 0]);
                let over_white = composite_over_rgb(med, [255, 255, 255]);
                Some((over_black, Some(over_white)))
            } else {
                // Bare text or translucent scrim over video footage: skip isolated DOM check
                None
            }
        } else {
            None
        };

        let Some((bg_primary, bg_alt)) = resolved_bg else {
            continue;
        };

        // Evaluate WCAG 2.1 large-text threshold in design-space CSS pixels (not physical DPR-scaled px)
        let is_large = cand.font_px >= 24.0 || (cand.font_px >= 19.0 && cand.font_weight >= 700);
        let required = if is_large { 3.0 } else { 4.5 };

        let fg_on_primary = composite_over_rgb(cand.fg_rgba, bg_primary);
        let mut ratio = wcag_contrast_ratio(fg_on_primary, bg_primary);
        let mut worst_bg = bg_primary;
        if let Some(alt_bg) = bg_alt {
            let fg_on_alt = composite_over_rgb(cand.fg_rgba, alt_bg);
            let alt_ratio = wcag_contrast_ratio(fg_on_alt, alt_bg);
            if alt_ratio < ratio {
                ratio = alt_ratio;
                worst_bg = alt_bg;
            }
        }
        if let Some(stroke) = cand.stroke_rgba
            && stroke[3] >= 200
        {
            let stroke_ratio = wcag_contrast_ratio(composite_over_rgb(stroke, worst_bg), worst_bg);
            ratio = ratio.max(stroke_ratio);
        }

        if ratio + 0.01 < required {
            let suggested = suggest_compliant_foreground_color(
                [cand.fg_rgba[0], cand.fg_rgba[1], cand.fg_rgba[2]],
                worst_bg,
                required,
            );
            let rounded_ratio = (ratio * 100.0).round() / 100.0;
            findings.push(GfxDomAuditFinding {
                code: "contrast_aa_failure".to_string(),
                severity: QaSeverity::Issue,
                timestamp_sec: ctx.timestamp_sec,
                selector: cand.selector.clone(),
                message: format!(
                    "Text '{}' ({}) has {rounded_ratio:.2}:1 contrast against #{:02X}{:02X}{:02X} (WCAG AA requires {required:.1}:1).",
                    cand.text, cand.selector, worst_bg[0], worst_bg[1], worst_bg[2]
                ),
                fix_hint: format!(
                    "Update text color on {} to {suggested} (or darken/opaque its backdrop card) to pass {required:.1}:1 WCAG AA.",
                    cand.selector
                ),
                suggested_color: Some(suggested),
                measured_ratio: Some(rounded_ratio),
            });
        }
    }
    findings
}

struct ClipAuditContext<'a> {
    brand_tokens: &'a BrandTokens,
    saved_assets: &'a [SavedCodeAsset],
    brand_fonts: &'a [BrandFontData],
    brand_bg_rgb: [u8; 3],
    v_clips: &'a [&'a Clip],
    caption_clips: &'a [&'a Clip],
    aspect_str: &'a str,
    is_portrait: bool,
    fast_preflight: bool,
}

fn collect_audit_caption_clips(project: &Project) -> Vec<&Clip> {
    let any_overlay_solo = project
        .tracks
        .iter()
        .any(|t| matches!(t.kind, TrackKind::Gfx | TrackKind::Text) && t.solo);
    project
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Text && !t.muted && (!any_overlay_solo || t.solo))
        .flat_map(|t| t.clips.iter())
        .filter(|c| {
            matches!(c.payload, ClipKind::Caption { .. })
                && c.start_sec.is_finite()
                && c.duration_sec.is_finite()
                && c.duration_sec > 0.0
        })
        .collect()
}

fn collect_audit_target_gfx_clips<'a>(
    project: &'a Project,
    only_clip_ids: Option<&HashSet<String>>,
) -> Vec<&'a Clip> {
    let any_overlay_solo = project
        .tracks
        .iter()
        .any(|t| matches!(t.kind, TrackKind::Gfx | TrackKind::Text) && t.solo);
    let mut out = Vec::new();
    for target_kind in [TrackKind::Gfx, TrackKind::Text] {
        for track in project.tracks.iter().rev() {
            if track.kind != target_kind || track.muted {
                continue;
            }
            if any_overlay_solo && !track.solo {
                continue;
            }
            for clip in &track.clips {
                if matches!(clip.payload, ClipKind::Gfx { .. })
                    && clip.duration_sec.is_finite()
                    && clip.duration_sec > 0.05
                    && only_clip_ids.is_none_or(|ids| ids.contains(&clip.id))
                {
                    out.push(clip);
                }
            }
        }
    }
    out
}

fn compute_caption_band_fracs(
    clip: &Clip,
    caption_clips: &[&Clip],
    is_portrait: bool,
) -> Vec<[f64; 2]> {
    let clip_end = clip.start_sec + clip.duration_sec;
    caption_clips
        .iter()
        .filter(|cap| {
            cap.id != clip.id
                && matches!(cap.payload, ClipKind::Caption { .. })
                && clip.start_sec < cap.start_sec + cap.duration_sec
                && cap.start_sec < clip_end
        })
        .map(|cap| {
            let raw_y = if cap.transform.y.is_finite() {
                cap.transform.y
            } else {
                0.0
            };
            let max_y = if is_portrait { 0.32 } else { 0.42 };
            let clamped_y = raw_y.clamp(-0.35, max_y);
            let max_top = if is_portrait { 76.0 } else { 84.0 };
            let top_pct = (50.0 + clamped_y * 78.0).clamp(12.0, max_top) / 100.0;
            [(top_pct - 0.055).max(0.0), (top_pct + 0.065).min(1.0)]
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn audit_clip_with_session(
    session: &mut ChromiumCdpSession,
    profile_root: &Path,
    clip_idx: usize,
    clip: &Clip,
    ctx: &ClipAuditContext<'_>,
) -> Result<Option<ClipGfxDomAudit>, MediaError> {
    let Some(body_html) = resolve_gfx_body_html(clip, ctx.saved_assets) else {
        return Ok(None);
    };
    let is_dynamic = has_dynamic_gfx_animation(&body_html);
    let is_full_canvas = clip_html_is_full_canvas(&body_html);
    let clip_end = clip.start_sec + clip.duration_sec;

    let has_video_backdrop = ctx
        .v_clips
        .iter()
        .any(|v| clip.start_sec < v.start_sec + v.duration_sec && v.start_sec < clip_end);

    // Compute active overlapping caption vertical band fractions across Text tracks (e.g. 64vh..76vh in 9:16 default)
    let caption_band_fracs = compute_caption_band_fracs(clip, ctx.caption_clips, ctx.is_portrait);

    let doc = build_overlay_html(
        &body_html,
        ctx.brand_tokens,
        ctx.brand_fonts,
        clip.duration_sec,
        0.0,
    );
    let _ = (profile_root, clip_idx);
    session.navigate_html_in_memory(&doc)?;
    session.evaluate_js(GFX_AUDIT_PROBE_JS)?;

    let (sample_times, contrast_indices) =
        build_clip_audit_timestamps(clip.duration_sec, is_dynamic, ctx.fast_preflight);
    let mut samples: Vec<(f64, JsAuditSample)> = Vec::with_capacity(sample_times.len());
    let mut raw_contrast_findings: Vec<GfxDomAuditFinding> = Vec::new();

    for (idx, &local_t) in sample_times.iter().enumerate() {
        let collect_contrast = contrast_indices.contains(&idx);
        session.evaluate_js(&format!(
            "window.__solarisSeek({local_t:.6}); void document.body.offsetHeight;"
        ))?;
        let ctx_json = json!({
            "aspect": ctx.aspect_str,
            "captionBandFrac": caption_band_fracs.first().copied(),
            "captionBandFracs": caption_band_fracs,
            "collectContrast": collect_contrast,
        });
        let eval_res = session.evaluate_js(&format!("window.__solarisAuditSample({ctx_json})"))?;
        let val = eval_res
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .ok_or_else(|| {
                MediaError::ParseError("CDP __solarisAuditSample returned no value".to_string())
            })?;
        let sample: JsAuditSample = serde_json::from_value(val).map_err(|e| {
            MediaError::ParseError(format!("failed to parse __solarisAuditSample: {e}"))
        })?;

        if collect_contrast && !sample.contrast_candidates.is_empty() {
            let need_screenshot = sample
                .contrast_candidates
                .iter()
                .any(|c| c.css_bg_rgb.is_none());
            let decoded_png = if need_screenshot {
                let hide_selectors: Vec<&str> = sample
                    .contrast_candidates
                    .iter()
                    .filter(|c| c.css_bg_rgb.is_none())
                    .map(|c| c.selector.as_str())
                    .collect();
                let sel_json =
                    serde_json::to_string(&hide_selectors).unwrap_or_else(|_| "[]".into());
                session.evaluate_js(&format!("window.__solarisContrastPrepare({sel_json})"))?;
                let png_res = session.capture_png_bytes();
                // ALWAYS restore glyph paint before handling screenshot errors
                let _ = session.evaluate_js(
                    "window.__solarisContrastRestore && window.__solarisContrastRestore();",
                );
                let png_bytes = png_res?;
                decode_png_rgba(&png_bytes).ok()
            } else {
                None
            };

            let wcag_ctx = WcagEvalContext {
                css_w: sample.inner_w,
                css_h: sample.inner_h,
                brand_bg_rgb: ctx.brand_bg_rgb,
                has_video_backdrop,
                timestamp_sec: local_t,
            };
            let c_findings = evaluate_wcag_for_sample(
                &sample.contrast_candidates,
                decoded_png.as_ref(),
                &wcag_ctx,
            );
            raw_contrast_findings.extend(c_findings);
        }

        samples.push((local_t, sample));
    }

    let mut report = aggregate_clip_samples(
        clip.duration_sec,
        is_dynamic,
        is_full_canvas,
        has_video_backdrop,
        sample_times,
        &samples,
        raw_contrast_findings,
    );
    if let ClipKind::Gfx { gfx } = &clip.payload
        && !gfx.motion_assertions.is_empty()
    {
        let assertion_findings =
            evaluate_motion_assertions(session, clip.duration_sec, &gfx.motion_assertions)?;
        report.findings.extend(assertion_findings);
    }
    Ok(Some(ClipGfxDomAudit {
        clip_id: clip.id.clone(),
        clip_label: clip.label.clone(),
        clip_start_sec: clip.start_sec,
        report,
    }))
}

struct PreparedCdpAuditEnv<'a> {
    chrome: &'a Path,
    gfx_w: u32,
    gfx_h: u32,
    gfx_dpr: f64,
    aspect_str: String,
    is_portrait: bool,
    brand_bg_rgb: [u8; 3],
    v_clips: Vec<&'a Clip>,
    caption_clips: Vec<&'a Clip>,
}

struct CdpAuditSession {
    profile_root: PathBuf,
    // Declare `session` before `_profile_guard` so Rust drops Chromium first and
    // terminates/reaps the process before deleting `profile_root`.
    session: ChromiumCdpSession,
    _profile_guard: TempDirGuard,
}

impl CdpAuditSession {
    fn launch(chrome: &Path, width: u32, height: u32, dpr: f64) -> Result<Self, MediaError> {
        let profile_root =
            std::env::temp_dir().join(format!("solaris-cdp-audit-{}", Uuid::new_v4()));
        fs::create_dir_all(&profile_root)?;
        let profile_guard = TempDirGuard(profile_root.clone());

        let mut session = ChromiumCdpSession::launch(chrome, width, height, &profile_root)?;
        session.set_viewport(width, height, dpr)?;

        Ok(CdpAuditSession {
            profile_root,
            session,
            _profile_guard: profile_guard,
        })
    }
}

impl PreparedCdpAuditEnv<'_> {
    fn launch_session(&self) -> Result<CdpAuditSession, MediaError> {
        CdpAuditSession::launch(self.chrome, self.gfx_w, self.gfx_h, self.gfx_dpr)
    }
}

fn prepare_cdp_audit_env<'a>(
    toolchain: &'a MediaToolchain,
    project: &'a Project,
    brand_tokens: &BrandTokens,
) -> Result<PreparedCdpAuditEnv<'a>, MediaError> {
    let chrome = toolchain.chromium_path.as_deref().ok_or_else(|| {
        MediaError::ToolchainUnavailable(
            "headless Chromium not found; skipping deterministic DOM/contrast audit".to_string(),
        )
    })?;

    let w = project.canvas.width.max(2);
    let h = project.canvas.height.max(2);
    let (gfx_w, gfx_h, gfx_dpr) = gfx_design_viewport(w, h);
    let aspect_str = if h > w {
        "9:16"
    } else if w > h {
        "16:9"
    } else {
        "1:1"
    }
    .to_string();
    let is_portrait = h > w;

    let brand_bg_rgb = parse_hex_rgb_or_default(&brand_tokens.bg, [8, 4, 4]);
    let v_clips: Vec<&Clip> = project
        .tracks
        .iter()
        .filter(|t| (t.id == "v1" || t.id == "v2") && !t.muted)
        .flat_map(|t| t.clips.iter())
        .filter(|c| c.duration_sec > 0.0)
        .collect();
    let caption_clips = collect_audit_caption_clips(project);

    Ok(PreparedCdpAuditEnv {
        chrome,
        gfx_w,
        gfx_h,
        gfx_dpr,
        aspect_str,
        is_portrait,
        brand_bg_rgb,
        v_clips,
        caption_clips,
    })
}

fn resolve_gfx_audit_worker_count_with_cores(
    clip_count: usize,
    available_cores: usize,
    env_override: Option<usize>,
) -> usize {
    if clip_count <= 1 {
        return 1;
    }
    let desired = env_override
        .filter(|&n| n > 0)
        .map(|n| n.clamp(1, MAX_CONFIGURED_OVERLAY_WORKERS))
        .unwrap_or_else(|| available_cores.clamp(1, DEFAULT_MAX_OVERLAY_WORKERS));
    desired.min(clip_count).max(1)
}

fn resolve_gfx_audit_worker_count(clip_count: usize, env_override: Option<usize>) -> usize {
    let available_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2);
    resolve_gfx_audit_worker_count_with_cores(clip_count, available_cores, env_override)
}

fn run_parallel_audit_pool<T, R, S, FInit, FWork>(
    items: Vec<T>,
    worker_count: usize,
    init_worker: FInit,
    work_item: FWork,
) -> Result<Vec<R>, MediaError>
where
    T: Send,
    R: Send,
    FInit: Fn() -> Result<S, MediaError> + Sync,
    FWork: Fn(&mut S, usize, T) -> Result<Option<R>, MediaError> + Sync,
{
    if worker_count <= 1 {
        let mut session = init_worker()?;
        let mut audits = Vec::with_capacity(items.len());
        for (clip_idx, item) in items.into_iter().enumerate() {
            if let Some(audit) = work_item(&mut session, clip_idx, item)? {
                audits.push(audit);
            }
        }
        return Ok(audits);
    }

    let queue: Mutex<VecDeque<(usize, T)>> = Mutex::new(items.into_iter().enumerate().collect());
    let results: Mutex<Vec<(usize, R)>> = Mutex::new(Vec::new());
    let first_error: Mutex<Option<MediaError>> = Mutex::new(None);
    let abort_flag = AtomicBool::new(false);

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let queue_ref = &queue;
            let results_ref = &results;
            let err_ref = &first_error;
            let abort_ref = &abort_flag;
            let init_ref = &init_worker;
            let work_ref = &work_item;
            scope.spawn(move || {
                if abort_ref.load(Ordering::Acquire) {
                    return;
                }
                let mut session = match init_ref() {
                    Ok(session) => session,
                    Err(err) => {
                        abort_ref.store(true, Ordering::Release);
                        if let Ok(mut guard) = err_ref.lock()
                            && guard.is_none()
                        {
                            *guard = Some(err);
                        }
                        return;
                    }
                };
                loop {
                    if abort_ref.load(Ordering::Acquire) {
                        break;
                    }
                    let next_item = queue_ref.lock().ok().and_then(|mut q| q.pop_front());
                    let Some((clip_idx, item)) = next_item else {
                        break;
                    };
                    match work_ref(&mut session, clip_idx, item) {
                        Ok(Some(audit)) => {
                            if let Ok(mut guard) = results_ref.lock() {
                                guard.push((clip_idx, audit));
                            }
                        }
                        Ok(None) => {}
                        Err(err) => {
                            abort_ref.store(true, Ordering::Release);
                            if let Ok(mut guard) = err_ref.lock()
                                && guard.is_none()
                            {
                                *guard = Some(err);
                            }
                            break;
                        }
                    }
                }
            });
        }
    });

    if let Some(err) = first_error.into_inner().ok().flatten() {
        return Err(err);
    }
    let mut ordered = results.into_inner().unwrap_or_default();
    ordered.sort_by_key(|(clip_idx, _)| *clip_idx);
    Ok(ordered.into_iter().map(|(_, audit)| audit).collect())
}

pub const DEFAULT_CDP_AUDIT_POOL_MAX_SESSIONS_CAP: usize = 4;
pub const MAX_CDP_AUDIT_POOL_SESSIONS: usize = 8;
pub const DEFAULT_CDP_AUDIT_IDLE_TTL_SECS: u64 = 60;
pub const DEFAULT_CDP_AUDIT_MAX_REUSE_COUNT: u64 = 100;

/// Configuration for [`CdpAuditSessionPool`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CdpAuditSessionPoolConfig {
    pub max_sessions: usize,
    pub idle_ttl: Duration,
    pub max_reuse_count: u64,
}

impl Default for CdpAuditSessionPoolConfig {
    fn default() -> Self {
        let default_cap = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .clamp(1, DEFAULT_CDP_AUDIT_POOL_MAX_SESSIONS_CAP);
        Self {
            max_sessions: default_cap,
            idle_ttl: Duration::from_secs(DEFAULT_CDP_AUDIT_IDLE_TTL_SECS),
            max_reuse_count: DEFAULT_CDP_AUDIT_MAX_REUSE_COUNT,
        }
    }
}

/// Runtime telemetry snapshot for [`CdpAuditSessionPool`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CdpAuditSessionPoolStats {
    pub cold_launches: u64,
    pub warm_reuses: u64,
    pub unhealthy_evictions: u64,
    pub max_reuse_recycles: u64,
    pub idle_evictions: u64,
    pub shutdown_drains: u64,
    pub active_sessions: usize,
    pub peak_active_sessions: usize,
    pub idle_sessions: usize,
}

trait PoolableAuditSession: Send + 'static {
    fn reset_for_audit(&mut self, css_w: u32, css_h: u32, dpr: f64) -> Result<(), MediaError>;
}

impl PoolableAuditSession for CdpAuditSession {
    fn reset_for_audit(&mut self, css_w: u32, css_h: u32, dpr: f64) -> Result<(), MediaError> {
        self.session.reset_for_audit(css_w, css_h, dpr)
    }
}

struct PooledAuditEntry<S> {
    session: S,
    chrome_path: PathBuf,
    use_count: u64,
    last_used_at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CdpPoolLane {
    Interactive,
    Export,
}

struct PoolPermit {
    // Drop `_total_permit` before `_export_permit` so waiting interactive callers unblock first.
    _total_permit: tokio::sync::OwnedSemaphorePermit,
    _export_permit: Option<tokio::sync::OwnedSemaphorePermit>,
}

struct PooledSessionLease<S: PoolableAuditSession> {
    core: Arc<CdpSessionPoolCore<S>>,
    chrome_path: PathBuf,
    reset_w: u32,
    reset_h: u32,
    reset_dpr: f64,
    use_count: u64,
    session: Option<S>,
    healthy: bool,
    // Held until after `Drop::drop` returns the session to `core.idle` or destroys it.
    _permit: PoolPermit,
}

impl<S: PoolableAuditSession> PooledSessionLease<S> {
    fn session(&self) -> &S {
        self.session
            .as_ref()
            .expect("pooled session lease must hold a live session")
    }

    fn session_mut(&mut self) -> &mut S {
        self.session
            .as_mut()
            .expect("pooled session lease must hold a live session")
    }

    fn mark_healthy(&mut self) {
        self.healthy = true;
    }
}

impl<S: PoolableAuditSession> Drop for PooledSessionLease<S> {
    fn drop(&mut self) {
        let Some(mut session) = self.session.take() else {
            return;
        };
        self.core.active_sessions.fetch_sub(1, Ordering::AcqRel);
        if !self.healthy {
            drop(session);
            self.core
                .unhealthy_evictions
                .fetch_add(1, Ordering::Relaxed);
            return;
        }
        let next_use_count = self.use_count + 1;
        if self.core.is_closed() {
            drop(session);
            self.core.shutdown_drains.fetch_add(1, Ordering::Relaxed);
        } else if next_use_count >= self.core.config.max_reuse_count {
            drop(session);
            self.core.max_reuse_recycles.fetch_add(1, Ordering::Relaxed);
        } else if session
            .reset_for_audit(self.reset_w, self.reset_h, self.reset_dpr)
            .is_err()
        {
            drop(session);
            self.core
                .unhealthy_evictions
                .fetch_add(1, Ordering::Relaxed);
        } else {
            let mut guard = self.core.idle.lock().unwrap_or_else(|e| e.into_inner());
            if self.core.is_closed() {
                drop(guard);
                drop(session);
                self.core.shutdown_drains.fetch_add(1, Ordering::Relaxed);
            } else {
                guard.push_back(PooledAuditEntry {
                    session,
                    chrome_path: std::mem::take(&mut self.chrome_path),
                    use_count: next_use_count,
                    last_used_at: Instant::now(),
                });
            }
        }
    }
}

struct CdpSessionPoolCore<S: PoolableAuditSession> {
    config: CdpAuditSessionPoolConfig,
    semaphore: Arc<Semaphore>,
    export_semaphore: Arc<Semaphore>,
    idle: Mutex<VecDeque<PooledAuditEntry<S>>>,
    shutdown: CancellationToken,
    closed: AtomicBool,
    cold_launches: AtomicU64,
    warm_reuses: AtomicU64,
    unhealthy_evictions: AtomicU64,
    max_reuse_recycles: AtomicU64,
    idle_evictions: AtomicU64,
    shutdown_drains: AtomicU64,
    active_sessions: AtomicUsize,
    peak_active_sessions: AtomicUsize,
}

impl<S: PoolableAuditSession> CdpSessionPoolCore<S> {
    fn new(config: CdpAuditSessionPoolConfig, shutdown: CancellationToken) -> Self {
        let clamped_config = CdpAuditSessionPoolConfig {
            max_sessions: config.max_sessions.clamp(1, MAX_CDP_AUDIT_POOL_SESSIONS),
            idle_ttl: config.idle_ttl,
            max_reuse_count: config.max_reuse_count.max(1),
        };
        let export_max_sessions = if clamped_config.max_sessions >= 2 {
            clamped_config.max_sessions - 1
        } else {
            1
        };
        Self {
            semaphore: Arc::new(Semaphore::new(clamped_config.max_sessions)),
            export_semaphore: Arc::new(Semaphore::new(export_max_sessions)),
            config: clamped_config,
            idle: Mutex::new(VecDeque::new()),
            shutdown,
            closed: AtomicBool::new(false),
            cold_launches: AtomicU64::new(0),
            warm_reuses: AtomicU64::new(0),
            unhealthy_evictions: AtomicU64::new(0),
            max_reuse_recycles: AtomicU64::new(0),
            idle_evictions: AtomicU64::new(0),
            shutdown_drains: AtomicU64::new(0),
            active_sessions: AtomicUsize::new(0),
            peak_active_sessions: AtomicUsize::new(0),
        }
    }

    fn lane_cap(&self, lane: CdpPoolLane) -> usize {
        match lane {
            CdpPoolLane::Interactive => self.config.max_sessions,
            CdpPoolLane::Export => {
                if self.config.max_sessions >= 2 {
                    self.config.max_sessions - 1
                } else {
                    1
                }
            }
        }
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire) || self.shutdown.is_cancelled()
    }

    fn stats(&self) -> CdpAuditSessionPoolStats {
        let idle_sessions = self.idle.lock().unwrap_or_else(|e| e.into_inner()).len();
        CdpAuditSessionPoolStats {
            cold_launches: self.cold_launches.load(Ordering::Relaxed),
            warm_reuses: self.warm_reuses.load(Ordering::Relaxed),
            unhealthy_evictions: self.unhealthy_evictions.load(Ordering::Relaxed),
            max_reuse_recycles: self.max_reuse_recycles.load(Ordering::Relaxed),
            idle_evictions: self.idle_evictions.load(Ordering::Relaxed),
            shutdown_drains: self.shutdown_drains.load(Ordering::Relaxed),
            active_sessions: self.active_sessions.load(Ordering::Acquire),
            peak_active_sessions: self.peak_active_sessions.load(Ordering::Acquire),
            idle_sessions,
        }
    }

    async fn acquire_one_permit(&self, lane: CdpPoolLane) -> Result<PoolPermit, MediaError> {
        if self.is_closed() {
            return Err(MediaError::ProcessFailed(
                "CDP audit session pool is shut down".to_string(),
            ));
        }
        let export_permit = match lane {
            CdpPoolLane::Interactive => None,
            CdpPoolLane::Export => {
                let permit = tokio::select! {
                    biased;
                    _ = self.shutdown.cancelled() => {
                        return Err(MediaError::ProcessFailed(
                            "CDP audit session pool is shut down".to_string(),
                        ));
                    }
                    permit = Arc::clone(&self.export_semaphore).acquire_owned() => {
                        permit.map_err(|_| {
                            MediaError::ProcessFailed(
                                "CDP audit session pool is shut down".to_string(),
                            )
                        })?
                    }
                };
                if self.is_closed() {
                    return Err(MediaError::ProcessFailed(
                        "CDP audit session pool is shut down".to_string(),
                    ));
                }
                Some(permit)
            }
        };
        let total_permit = tokio::select! {
            biased;
            _ = self.shutdown.cancelled() => {
                return Err(MediaError::ProcessFailed(
                    "CDP audit session pool is shut down".to_string(),
                ));
            }
            permit = Arc::clone(&self.semaphore).acquire_owned() => {
                permit.map_err(|_| {
                    MediaError::ProcessFailed("CDP audit session pool is shut down".to_string())
                })?
            }
        };
        if self.is_closed() {
            return Err(MediaError::ProcessFailed(
                "CDP audit session pool is shut down".to_string(),
            ));
        }
        Ok(PoolPermit {
            _total_permit: total_permit,
            _export_permit: export_permit,
        })
    }

    fn try_acquire_one_permit(&self, lane: CdpPoolLane) -> Option<PoolPermit> {
        if self.is_closed() {
            return None;
        }
        match lane {
            CdpPoolLane::Interactive => {
                let total_permit = Arc::clone(&self.semaphore).try_acquire_owned().ok()?;
                if self.is_closed() {
                    return None;
                }
                Some(PoolPermit {
                    _total_permit: total_permit,
                    _export_permit: None,
                })
            }
            CdpPoolLane::Export => {
                let export_permit = Arc::clone(&self.export_semaphore)
                    .try_acquire_owned()
                    .ok()?;
                let Ok(total_permit) = Arc::clone(&self.semaphore).try_acquire_owned() else {
                    drop(export_permit);
                    return None;
                };
                if self.is_closed() {
                    return None;
                }
                Some(PoolPermit {
                    _total_permit: total_permit,
                    _export_permit: Some(export_permit),
                })
            }
        }
    }

    async fn acquire_permits(
        &self,
        desired: usize,
        lane: CdpPoolLane,
    ) -> Result<Vec<PoolPermit>, MediaError> {
        let target = desired.clamp(1, self.lane_cap(lane));
        let mut permits = Vec::with_capacity(target);
        // Always await at least one permit while holding none to guarantee deadlock freedom.
        permits.push(self.acquire_one_permit(lane).await?);
        while permits.len() < target {
            let Some(extra) = self.try_acquire_one_permit(lane) else {
                break;
            };
            permits.push(extra);
        }
        Ok(permits)
    }

    fn checkout_or_launch_with_permit<FLaunch>(
        self: &Arc<Self>,
        permit: PoolPermit,
        chrome_path: PathBuf,
        reset_w: u32,
        reset_h: u32,
        reset_dpr: f64,
        launch_fn: FLaunch,
    ) -> Result<PooledSessionLease<S>, MediaError>
    where
        FLaunch: FnOnce() -> Result<S, MediaError>,
    {
        if self.is_closed() {
            return Err(MediaError::ProcessFailed(
                "CDP audit session pool is shut down".to_string(),
            ));
        }

        let (session, use_count) =
            if let Some(warm) = self.checkout_warm(&chrome_path, reset_w, reset_h, reset_dpr) {
                warm
            } else {
                if self.is_closed() {
                    return Err(MediaError::ProcessFailed(
                        "CDP audit session pool is shut down".to_string(),
                    ));
                }
                let mut fresh = launch_fn()?;
                if let Err(err) = fresh.reset_for_audit(reset_w, reset_h, reset_dpr) {
                    drop(fresh);
                    self.unhealthy_evictions.fetch_add(1, Ordering::Relaxed);
                    return Err(err);
                }
                self.cold_launches.fetch_add(1, Ordering::Relaxed);
                (fresh, 0)
            };

        let current = self.active_sessions.fetch_add(1, Ordering::AcqRel) + 1;
        self.peak_active_sessions
            .fetch_max(current, Ordering::AcqRel);

        Ok(PooledSessionLease {
            core: Arc::clone(self),
            chrome_path,
            reset_w,
            reset_h,
            reset_dpr,
            use_count,
            session: Some(session),
            healthy: false,
            _permit: permit,
        })
    }

    fn take_expired_idle(&self) -> Vec<PooledAuditEntry<S>> {
        let now = Instant::now();
        let mut guard = self.idle.lock().unwrap_or_else(|e| e.into_inner());
        let mut kept = VecDeque::with_capacity(guard.len());
        let mut expired = Vec::new();
        while let Some(entry) = guard.pop_front() {
            if now.saturating_duration_since(entry.last_used_at) >= self.config.idle_ttl {
                expired.push(entry);
            } else {
                kept.push_back(entry);
            }
        }
        *guard = kept;
        expired
    }

    fn reap_idle(&self) -> usize {
        let expired = self.take_expired_idle();
        let count = expired.len();
        drop(expired);
        if count > 0 {
            self.idle_evictions
                .fetch_add(count as u64, Ordering::Relaxed);
        }
        count
    }

    async fn reap_idle_async(&self) -> usize {
        let expired = self.take_expired_idle();
        let count = expired.len();
        if count > 0 {
            let _ = tokio::task::spawn_blocking(move || drop(expired)).await;
            self.idle_evictions
                .fetch_add(count as u64, Ordering::Relaxed);
        }
        count
    }

    fn take_all_idle_and_close(&self) -> Vec<PooledAuditEntry<S>> {
        let mut guard = self.idle.lock().unwrap_or_else(|e| e.into_inner());
        self.closed.store(true, Ordering::Release);
        self.semaphore.close();
        self.export_semaphore.close();
        guard.drain(..).collect()
    }

    fn drain(&self) -> usize {
        let drained = self.take_all_idle_and_close();
        let count = drained.len();
        drop(drained);
        if count > 0 {
            self.shutdown_drains
                .fetch_add(count as u64, Ordering::Relaxed);
        }
        count
    }

    async fn drain_async(&self) -> usize {
        let drained = self.take_all_idle_and_close();
        let count = drained.len();
        if count > 0 {
            let _ = tokio::task::spawn_blocking(move || drop(drained)).await;
            self.shutdown_drains
                .fetch_add(count as u64, Ordering::Relaxed);
        }
        count
    }

    fn checkout_warm(
        &self,
        chrome_path: &Path,
        gfx_w: u32,
        gfx_h: u32,
        gfx_dpr: f64,
    ) -> Option<(S, u64)> {
        loop {
            let now = Instant::now();
            let mut discarded = Vec::new();
            let candidate = {
                let mut guard = self.idle.lock().unwrap_or_else(|e| e.into_inner());
                let mut found = None;
                while let Some(entry) = guard.pop_back() {
                    if now.saturating_duration_since(entry.last_used_at) >= self.config.idle_ttl {
                        self.idle_evictions.fetch_add(1, Ordering::Relaxed);
                        discarded.push(entry);
                        continue;
                    }
                    if entry.use_count >= self.config.max_reuse_count {
                        self.max_reuse_recycles.fetch_add(1, Ordering::Relaxed);
                        discarded.push(entry);
                        continue;
                    }
                    if entry.chrome_path != chrome_path {
                        discarded.push(entry);
                        continue;
                    }
                    found = Some(entry);
                    break;
                }
                found
            };
            // Always tear down discarded Chromium processes outside the mutex lock.
            drop(discarded);

            let mut entry = candidate?;
            if entry.session.reset_for_audit(gfx_w, gfx_h, gfx_dpr).is_ok() {
                self.warm_reuses.fetch_add(1, Ordering::Relaxed);
                return Some((entry.session, entry.use_count));
            }
            // Pre-audit reset failed (crashed browser, timeout, or non-opaque frame): discard.
            drop(entry);
            self.unhealthy_evictions.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[cfg(test)]
    async fn execute<R, FLaunch, FWork>(
        self: &Arc<Self>,
        chrome_path: PathBuf,
        gfx_w: u32,
        gfx_h: u32,
        gfx_dpr: f64,
        launch_fn: FLaunch,
        work_fn: FWork,
    ) -> Result<R, MediaError>
    where
        R: Send + 'static,
        FLaunch: FnOnce() -> Result<S, MediaError> + Send + 'static,
        FWork: FnOnce(&mut S) -> Result<R, MediaError> + Send + 'static,
    {
        let permit = self.acquire_one_permit(CdpPoolLane::Interactive).await?;
        let core = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            let mut lease = core.checkout_or_launch_with_permit(
                permit,
                chrome_path,
                gfx_w,
                gfx_h,
                gfx_dpr,
                launch_fn,
            )?;
            let out = work_fn(lease.session_mut())?;
            lease.mark_healthy();
            Ok(out)
        })
        .await
        .map_err(|e| MediaError::ProcessFailed(format!("CDP audit task join error: {e}")))?
    }
}

/// Bounded warm headless Chromium CDP session pool with idle TTL eviction and shutdown draining.
pub struct CdpAuditSessionPool {
    core: Arc<CdpSessionPoolCore<CdpAuditSession>>,
    stop_reaper: CancellationToken,
}

impl CdpAuditSessionPool {
    pub fn new(config: CdpAuditSessionPoolConfig, shutdown: CancellationToken) -> Self {
        let stop_reaper = shutdown.child_token();
        Self {
            core: Arc::new(CdpSessionPoolCore::new(config, shutdown)),
            stop_reaper,
        }
    }

    pub fn config(&self) -> CdpAuditSessionPoolConfig {
        self.core.config
    }

    pub fn stats(&self) -> CdpAuditSessionPoolStats {
        self.core.stats()
    }

    /// Synchronously reaps idle sessions that have exceeded `idle_ttl`.
    pub fn reap_idle(&self) -> usize {
        self.core.reap_idle()
    }

    /// Asynchronously reaps idle sessions that have exceeded `idle_ttl` without blocking Tokio workers.
    pub async fn reap_idle_async(&self) -> usize {
        self.core.reap_idle_async().await
    }

    /// Closes the pool and drains all idle sessions synchronously.
    pub fn drain(&self) -> usize {
        self.core.drain()
    }

    /// Closes the pool and drains all idle sessions asynchronously (tearing down Chromium on a blocking thread).
    pub async fn drain_async(&self) -> usize {
        self.core.drain_async().await
    }

    /// Spawns a background Tokio task that periodically reaps idle sessions and immediately
    /// drains the pool when `shutdown` cancels or when this pool is dropped.
    pub fn spawn_reaper(&self) -> tokio::task::JoinHandle<()> {
        let weak: Weak<CdpSessionPoolCore<CdpAuditSession>> = Arc::downgrade(&self.core);
        let stop = self.stop_reaper.clone();
        let interval_dur = (self.core.config.idle_ttl / 2)
            .clamp(Duration::from_millis(25), Duration::from_secs(15));
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval_dur);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // Skip immediate initial tick.
            ticker.tick().await;
            loop {
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => {
                        if let Some(core) = weak.upgrade() {
                            let _ = core.drain_async().await;
                        }
                        break;
                    }
                    _ = ticker.tick() => {
                        let Some(core) = weak.upgrade() else {
                            break;
                        };
                        let _ = core.reap_idle_async().await;
                    }
                }
            }
        })
    }

    /// Runs a single-clip Chromium CDP preflight audit using a bounded warm pooled session.
    #[allow(clippy::too_many_arguments)]
    pub async fn audit_single_gfx_clip(
        &self,
        toolchain: MediaToolchain,
        project: Project,
        brand_tokens: BrandTokens,
        saved_assets: Vec<SavedCodeAsset>,
        brand_fonts: Vec<BrandFontData>,
        clip: Clip,
        fast_preflight: bool,
    ) -> Result<Option<ClipGfxDomAudit>, MediaError> {
        if !matches!(clip.payload, ClipKind::Gfx { .. })
            || !clip.duration_sec.is_finite()
            || clip.duration_sec <= 0.05
        {
            return Ok(None);
        }
        let Some(chrome_path) = toolchain.chromium_path.clone() else {
            return Err(MediaError::ToolchainUnavailable(
                "headless Chromium not found; skipping deterministic DOM/contrast audit"
                    .to_string(),
            ));
        };

        let w = project.canvas.width.max(2);
        let h = project.canvas.height.max(2);
        let (gfx_w, gfx_h, gfx_dpr) = gfx_design_viewport(w, h);

        let permit = self
            .core
            .acquire_one_permit(CdpPoolLane::Interactive)
            .await?;
        let core = Arc::clone(&self.core);
        tokio::task::spawn_blocking(move || {
            let env = prepare_cdp_audit_env(&toolchain, &project, &brand_tokens)?;
            let ctx = ClipAuditContext {
                brand_tokens: &brand_tokens,
                saved_assets: &saved_assets,
                brand_fonts: &brand_fonts,
                brand_bg_rgb: env.brand_bg_rgb,
                v_clips: &env.v_clips,
                caption_clips: &env.caption_clips,
                aspect_str: &env.aspect_str,
                is_portrait: env.is_portrait,
                fast_preflight,
            };
            let mut lease = core.checkout_or_launch_with_permit(
                permit,
                chrome_path,
                gfx_w,
                gfx_h,
                gfx_dpr,
                || env.launch_session(),
            )?;
            let profile_root = lease.session().profile_root.clone();
            let audit = audit_clip_with_session(
                &mut lease.session_mut().session,
                &profile_root,
                0,
                &clip,
                &ctx,
            )?;
            lease.mark_healthy();
            Ok(audit)
        })
        .await
        .map_err(|e| MediaError::ProcessFailed(format!("CDP audit task join error: {e}")))?
    }

    /// Runs a project-level deterministic Chromium CDP DOM, Safe-Zone, Craft, Motion & WCAG AA
    /// Contrast Audit across active `Gfx` clips using 1..=N warm pooled Chromium sessions.
    #[allow(clippy::too_many_arguments)]
    pub async fn audit_project_gfx(
        &self,
        toolchain: MediaToolchain,
        project: Project,
        brand_tokens: BrandTokens,
        saved_assets: Vec<SavedCodeAsset>,
        brand_fonts: Vec<BrandFontData>,
        only_clip_ids: Option<HashSet<String>>,
    ) -> Result<Vec<ClipGfxDomAudit>, MediaError> {
        let target_count = collect_audit_target_gfx_clips(&project, only_clip_ids.as_ref()).len();
        if target_count == 0 {
            return Ok(Vec::new());
        }
        let Some(chrome_path) = toolchain.chromium_path.clone() else {
            return Err(MediaError::ToolchainUnavailable(
                "headless Chromium not found; skipping deterministic DOM/contrast audit"
                    .to_string(),
            ));
        };

        let env_workers = std::env::var("SOLARIS_GFX_WORKERS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok());
        let desired_workers = resolve_gfx_audit_worker_count(target_count, env_workers);
        let permits = self
            .core
            .acquire_permits(desired_workers, CdpPoolLane::Interactive)
            .await?;
        let core = Arc::clone(&self.core);

        tokio::task::spawn_blocking(move || {
            let target_clips = collect_audit_target_gfx_clips(&project, only_clip_ids.as_ref());
            if target_clips.is_empty() {
                return Ok(Vec::new());
            }
            let env = prepare_cdp_audit_env(&toolchain, &project, &brand_tokens)?;
            let ctx = ClipAuditContext {
                brand_tokens: &brand_tokens,
                saved_assets: &saved_assets,
                brand_fonts: &brand_fonts,
                brand_bg_rgb: env.brand_bg_rgb,
                v_clips: &env.v_clips,
                caption_clips: &env.caption_clips,
                aspect_str: &env.aspect_str,
                is_portrait: env.is_portrait,
                fast_preflight: false,
            };

            if permits.len() <= 1 {
                let permit = permits.into_iter().next().expect("at least one permit");
                let mut lease = core.checkout_or_launch_with_permit(
                    permit,
                    chrome_path,
                    env.gfx_w,
                    env.gfx_h,
                    env.gfx_dpr,
                    || env.launch_session(),
                )?;
                let profile_root = lease.session().profile_root.clone();
                let mut audits = Vec::with_capacity(target_clips.len());
                for (clip_idx, clip) in target_clips.into_iter().enumerate() {
                    if let Some(audit) = audit_clip_with_session(
                        &mut lease.session_mut().session,
                        &profile_root,
                        clip_idx,
                        clip,
                        &ctx,
                    )? {
                        audits.push(audit);
                    }
                }
                lease.mark_healthy();
                return Ok(audits);
            }

            let queue: Mutex<VecDeque<(usize, &Clip)>> =
                Mutex::new(target_clips.into_iter().enumerate().collect());
            let results: Mutex<Vec<(usize, ClipGfxDomAudit)>> = Mutex::new(Vec::new());
            let first_error: Mutex<Option<MediaError>> = Mutex::new(None);
            let abort_flag = AtomicBool::new(false);

            std::thread::scope(|scope| {
                for permit in permits {
                    let core_ref = &core;
                    let env_ref = &env;
                    let ctx_ref = &ctx;
                    let chrome_ref = &chrome_path;
                    let queue_ref = &queue;
                    let results_ref = &results;
                    let err_ref = &first_error;
                    let abort_ref = &abort_flag;
                    scope.spawn(move || {
                        let mut permit_opt = Some(permit);
                        let mut lease_opt: Option<PooledSessionLease<CdpAuditSession>> = None;
                        let mut worker_failed = false;
                        loop {
                            if abort_ref.load(Ordering::Acquire) {
                                break;
                            }
                            let next_item = queue_ref.lock().ok().and_then(|mut q| q.pop_front());
                            let Some((clip_idx, clip)) = next_item else {
                                break;
                            };
                            if lease_opt.is_none() {
                                let Some(p) = permit_opt.take() else {
                                    break;
                                };
                                match core_ref.checkout_or_launch_with_permit(
                                    p,
                                    chrome_ref.clone(),
                                    env_ref.gfx_w,
                                    env_ref.gfx_h,
                                    env_ref.gfx_dpr,
                                    || env_ref.launch_session(),
                                ) {
                                    Ok(lease) => lease_opt = Some(lease),
                                    Err(err) => {
                                        worker_failed = true;
                                        abort_ref.store(true, Ordering::Release);
                                        if let Ok(mut guard) = err_ref.lock()
                                            && guard.is_none()
                                        {
                                            *guard = Some(err);
                                        }
                                        break;
                                    }
                                }
                            }
                            let lease = lease_opt.as_mut().expect("checked out lease");
                            let profile_root = lease.session().profile_root.clone();
                            match audit_clip_with_session(
                                &mut lease.session_mut().session,
                                &profile_root,
                                clip_idx,
                                clip,
                                ctx_ref,
                            ) {
                                Ok(Some(audit)) => {
                                    if let Ok(mut guard) = results_ref.lock() {
                                        guard.push((clip_idx, audit));
                                    }
                                }
                                Ok(None) => {}
                                Err(err) => {
                                    worker_failed = true;
                                    abort_ref.store(true, Ordering::Release);
                                    if let Ok(mut guard) = err_ref.lock()
                                        && guard.is_none()
                                    {
                                        *guard = Some(err);
                                    }
                                    break;
                                }
                            }
                        }
                        if !worker_failed && let Some(mut lease) = lease_opt {
                            lease.mark_healthy();
                        }
                    });
                }
            });

            if let Some(err) = first_error.into_inner().ok().flatten() {
                return Err(err);
            }
            let mut ordered = results.into_inner().unwrap_or_default();
            ordered.sort_by_key(|(clip_idx, _)| *clip_idx);
            Ok(ordered.into_iter().map(|(_, audit)| audit).collect())
        })
        .await
        .map_err(|e| MediaError::ProcessFailed(format!("CDP audit task join error: {e}")))?
    }

    /// Renders all unmuted active `G1 -> T1 -> T2` clips across a batch of `timestamps_sec` using
    /// 1..=N warm pooled Chromium CDP sessions (with CLI screenshot fallback if CDP is unavailable).
    #[allow(clippy::too_many_arguments)]
    pub async fn render_batch_frame_overlays(
        &self,
        toolchain: MediaToolchain,
        project: Project,
        timestamps_sec: Vec<f64>,
        brand_tokens: BrandTokens,
        saved_assets: Vec<SavedCodeAsset>,
        brand_fonts: Vec<BrandFontFace>,
        temp_dir: PathBuf,
    ) -> Result<Vec<Result<Vec<PathBuf>, MediaError>>, MediaError> {
        if timestamps_sec.is_empty() {
            return Ok(Vec::new());
        }

        let valid_mask: Vec<bool> = timestamps_sec
            .iter()
            .map(|t| t.is_finite() && *t >= 0.0)
            .collect();

        let (job_count, total_renders) = {
            let overlay_clips = collect_overlay_clips(&project);
            let mut jobs = 0usize;
            let mut renders = 0usize;
            for clip in overlay_clips {
                if !clip.start_sec.is_finite()
                    || !clip.duration_sec.is_finite()
                    || clip.duration_sec <= 0.0
                {
                    continue;
                }
                if matches!(clip.payload, ClipKind::Gfx { .. })
                    && resolve_gfx_body_html(clip, &saved_assets).is_none()
                {
                    continue;
                }
                let sample_count = timestamps_sec
                    .iter()
                    .enumerate()
                    .filter(|&(ts_idx, &time_sec)| {
                        valid_mask[ts_idx]
                            && time_sec >= clip.start_sec
                            && time_sec < clip.start_sec + clip.duration_sec
                    })
                    .count();
                if sample_count > 0 {
                    jobs += 1;
                    renders += sample_count;
                }
            }
            (jobs, renders)
        };

        if job_count == 0 {
            return Ok(valid_mask
                .into_iter()
                .map(|valid| {
                    if valid {
                        Ok(Vec::new())
                    } else {
                        Err(MediaError::ParseError(
                            "time_sec must be finite and >= 0".to_string(),
                        ))
                    }
                })
                .collect());
        }

        let Some(chrome_path) = toolchain.chromium_path.clone() else {
            return Err(MediaError::ToolchainUnavailable(
                "headless Chromium not found; cannot render batch frame overlays".to_string(),
            ));
        };

        let env_workers = std::env::var("SOLARIS_GFX_WORKERS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok());
        let desired_workers = resolve_overlay_worker_count(job_count, total_renders, env_workers);
        let permits = self
            .core
            .acquire_permits(desired_workers, CdpPoolLane::Interactive)
            .await?;
        let core = Arc::clone(&self.core);

        tokio::task::spawn_blocking(move || {
            let overlay_clips = collect_overlay_clips(&project);
            let mut clip_jobs: Vec<BatchOverlayClipJob<'_>> = Vec::new();
            for (clip_idx, clip) in overlay_clips.into_iter().enumerate() {
                if !clip.start_sec.is_finite()
                    || !clip.duration_sec.is_finite()
                    || clip.duration_sec <= 0.0
                {
                    continue;
                }
                if matches!(clip.payload, ClipKind::Gfx { .. })
                    && resolve_gfx_body_html(clip, &saved_assets).is_none()
                {
                    continue;
                }
                let samples: Vec<(usize, f64, f64)> = timestamps_sec
                    .iter()
                    .enumerate()
                    .filter(|&(ts_idx, &time_sec)| {
                        valid_mask[ts_idx]
                            && time_sec >= clip.start_sec
                            && time_sec < clip.start_sec + clip.duration_sec
                    })
                    .map(|(ts_idx, &time_sec)| {
                        let local_t = (time_sec - clip.start_sec).clamp(0.0, clip.duration_sec);
                        (ts_idx, time_sec, local_t)
                    })
                    .collect();
                if !samples.is_empty() {
                    clip_jobs.push(BatchOverlayClipJob {
                        clip_idx,
                        clip,
                        samples,
                    });
                }
            }

            if !temp_dir.as_os_str().is_empty() {
                fs::create_dir_all(&temp_dir)?;
            }

            let w = project.canvas.width.max(2);
            let h = project.canvas.height.max(2);
            let (gfx_w, gfx_h, gfx_dpr) = gfx_design_viewport(w, h);

            let ctx = BatchOverlayRenderContext {
                chrome: &chrome_path,
                brand_tokens: &brand_tokens,
                saved_assets: &saved_assets,
                brand_fonts: &brand_fonts,
                temp_dir: &temp_dir,
                canvas_w: w,
                canvas_h: h,
                gfx_w,
                gfx_h,
                gfx_dpr,
            };

            let mut per_ts_layers: Vec<Vec<(usize, PathBuf)>> =
                vec![Vec::new(); timestamps_sec.len()];
            let mut per_ts_errors: Vec<Option<String>> = vec![None; timestamps_sec.len()];

            if permits.len() <= 1 {
                let permit = permits.into_iter().next().expect("at least one permit");
                let mut lease_opt = match core.checkout_or_launch_with_permit(
                    permit,
                    chrome_path.clone(),
                    w,
                    h,
                    1.0,
                    || CdpAuditSession::launch(&chrome_path, w, h, 1.0),
                ) {
                    Ok(lease) => Some(lease),
                    Err(err) => {
                        if core.is_closed() {
                            return Err(err);
                        }
                        tracing::warn!(
                            error = %err,
                            "persistent CDP Chromium session unavailable for batch preview; falling back to CLI"
                        );
                        None
                    }
                };
                for job in &clip_jobs {
                    match render_batch_overlay_clip_job(
                        &ctx,
                        lease_opt.as_mut().map(|l| &mut l.session_mut().session),
                        job,
                    ) {
                        Ok(rendered) => {
                            for (ts_idx, clip_idx, png_path) in rendered {
                                per_ts_layers[ts_idx].push((clip_idx, png_path));
                            }
                        }
                        Err(err) => {
                            // Evict unhealthy session immediately; remaining jobs fall back to CLI.
                            lease_opt = None;
                            let msg = err.to_string();
                            for &(ts_idx, _, _) in &job.samples {
                                if per_ts_errors[ts_idx].is_none() {
                                    per_ts_errors[ts_idx] = Some(msg.clone());
                                }
                            }
                        }
                    }
                }
                if let Some(mut lease) = lease_opt {
                    lease.mark_healthy();
                }
            } else {
                let queue: Mutex<VecDeque<BatchOverlayClipJob<'_>>> = Mutex::new(clip_jobs.into());
                let collected_layers: Mutex<Vec<(usize, usize, PathBuf)>> = Mutex::new(Vec::new());
                let collected_errors: Mutex<Vec<(usize, String)>> = Mutex::new(Vec::new());
                let shutdown_error: Mutex<Option<MediaError>> = Mutex::new(None);

                std::thread::scope(|scope| {
                    for permit in permits {
                        let core_ref = &core;
                        let ctx_ref = &ctx;
                        let chrome_ref = &chrome_path;
                        let queue_ref = &queue;
                        let layers_ref = &collected_layers;
                        let errors_ref = &collected_errors;
                        let shutdown_err_ref = &shutdown_error;
                        scope.spawn(move || {
                            let mut permit_opt = Some(permit);
                            let mut lease_opt: Option<PooledSessionLease<CdpAuditSession>> = None;
                            let mut cdp_failed = false;
                            loop {
                                let next_job = queue_ref.lock().ok().and_then(|mut q| q.pop_front());
                                let Some(job) = next_job else {
                                    break;
                                };
                                if lease_opt.is_none()
                                    && !cdp_failed
                                    && let Some(p) = permit_opt.take()
                                {
                                    match core_ref.checkout_or_launch_with_permit(
                                        p,
                                        chrome_ref.clone(),
                                        w,
                                        h,
                                        1.0,
                                        || CdpAuditSession::launch(chrome_ref, w, h, 1.0),
                                    ) {
                                        Ok(lease) => lease_opt = Some(lease),
                                        Err(err) => {
                                            if core_ref.is_closed() {
                                                if let Ok(mut guard) = shutdown_err_ref.lock()
                                                    && guard.is_none()
                                                {
                                                    *guard = Some(err);
                                                }
                                                break;
                                            }
                                            tracing::warn!(
                                                error = %err,
                                                "persistent CDP Chromium worker unavailable for batch preview; falling back to CLI"
                                            );
                                            cdp_failed = true;
                                        }
                                    }
                                }
                                match render_batch_overlay_clip_job(
                                    ctx_ref,
                                    lease_opt.as_mut().map(|l| &mut l.session_mut().session),
                                    &job,
                                ) {
                                    Ok(rendered) => {
                                        if let Ok(mut guard) = layers_ref.lock() {
                                            guard.extend(rendered);
                                        }
                                    }
                                    Err(err) => {
                                        lease_opt = None;
                                        cdp_failed = true;
                                        let msg = err.to_string();
                                        if let Ok(mut guard) = errors_ref.lock() {
                                            for &(ts_idx, _, _) in &job.samples {
                                                guard.push((ts_idx, msg.clone()));
                                            }
                                        }
                                    }
                                }
                            }
                            if let Some(mut lease) = lease_opt {
                                lease.mark_healthy();
                            }
                        });
                    }
                });

                if let Some(err) = shutdown_error.into_inner().ok().flatten() {
                    return Err(err);
                }
                for (ts_idx, clip_idx, png_path) in
                    collected_layers.into_inner().unwrap_or_default()
                {
                    per_ts_layers[ts_idx].push((clip_idx, png_path));
                }
                for (ts_idx, msg) in collected_errors.into_inner().unwrap_or_default() {
                    if per_ts_errors[ts_idx].is_none() {
                        per_ts_errors[ts_idx] = Some(msg);
                    }
                }
            }

            let mut out = Vec::with_capacity(timestamps_sec.len());
            for ((valid, err_opt), mut layers) in
                valid_mask.into_iter().zip(per_ts_errors).zip(per_ts_layers)
            {
                if !valid {
                    out.push(Err(MediaError::ParseError(
                        "time_sec must be finite and >= 0".to_string(),
                    )));
                } else if let Some(msg) = err_opt {
                    out.push(Err(MediaError::ProcessFailed(msg)));
                } else {
                    layers.sort_by_key(|(clip_idx, _)| *clip_idx);
                    out.push(Ok(layers.into_iter().map(|(_, p)| p).collect()));
                }
            }
            Ok(out)
        })
        .await
        .map_err(|e| MediaError::ProcessFailed(format!("CDP batch overlay task join error: {e}")))?
    }

    /// Renders unmuted `G1 -> T1 -> T2` export overlays to transparent RGBA PNGs / sequences
    /// using 1..=N warm pooled Chromium sessions on the `Export` lane (reserving at least 1
    /// interactive permit when `max_sessions >= 2`). Preserves CLI screenshot fallback.
    #[allow(clippy::too_many_arguments)]
    pub async fn render_project_overlays_with_progress<F>(
        &self,
        toolchain: MediaToolchain,
        project: Project,
        brand_tokens: BrandTokens,
        assets: Vec<SavedCodeAsset>,
        brand_fonts: Vec<BrandFontData>,
        temp_dir: PathBuf,
        mut on_progress: F,
    ) -> Result<Vec<OverlayImageSpec>, MediaError>
    where
        F: FnMut(OverlayRenderProgress) + Send + 'static,
    {
        let (clip_count, total_frames) = {
            let overlay_clips = collect_overlay_clips_with_layer(&project);
            if overlay_clips.is_empty() {
                return Ok(Vec::new());
            }
            let project_fps = (project.canvas.fps_num.max(1) as f64
                / project.canvas.fps_den.max(1) as f64)
                .clamp(1.0, 60.0);
            let max_anim_frames = std::env::var("SOLARIS_GFX_MAX_FRAMES")
                .ok()
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|&v| v > 0)
                .unwrap_or(DEFAULT_MAX_ANIMATED_FRAMES);
            let overlay_fps = project_fps.min(30.0);
            let frames = overlay_clips
                .iter()
                .filter(|(_, c)| {
                    c.start_sec.is_finite() && c.duration_sec.is_finite() && c.duration_sec > 0.0
                })
                .map(|(_, clip)| match &clip.payload {
                    ClipKind::Gfx { .. } => {
                        let Some(body_html) = resolve_gfx_body_html(clip, &assets) else {
                            return 0;
                        };
                        if has_dynamic_gfx_animation(&body_html) && clip.duration_sec > 0.1 {
                            let raw_frames = (clip.duration_sec * overlay_fps).ceil() as usize;
                            raw_frames.clamp(2, max_anim_frames)
                        } else {
                            1
                        }
                    }
                    ClipKind::Caption { caption } => {
                        if caption.words.len() > 1 {
                            compute_caption_word_slices(clip, caption).len()
                        } else {
                            1
                        }
                    }
                    _ => 0,
                })
                .sum::<usize>()
                .max(1);
            (overlay_clips.len(), frames)
        };

        let Some(chrome_path) = toolchain.chromium_path.clone() else {
            return Err(MediaError::ToolchainUnavailable(
                "headless Chromium not found; cannot render G1/T1/T2 overlays".to_string(),
            ));
        };

        let env_workers = std::env::var("SOLARIS_GFX_WORKERS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok());
        let desired_workers = resolve_overlay_worker_count(clip_count, total_frames, env_workers);
        let permits = self
            .core
            .acquire_permits(desired_workers, CdpPoolLane::Export)
            .await?;
        let core = Arc::clone(&self.core);

        tokio::task::spawn_blocking(move || {
            let overlay_clips = collect_overlay_clips_with_layer(&project);
            if overlay_clips.is_empty() {
                return Ok(Vec::new());
            }
            if !temp_dir.as_os_str().is_empty() {
                fs::create_dir_all(&temp_dir)?;
            }

            let w = project.canvas.width.max(2);
            let h = project.canvas.height.max(2);
            let (gfx_w, gfx_h, gfx_dpr) = gfx_design_viewport(w, h);
            let project_fps = (project.canvas.fps_num.max(1) as f64
                / project.canvas.fps_den.max(1) as f64)
                .clamp(1.0, 60.0);
            let max_anim_frames = std::env::var("SOLARIS_GFX_MAX_FRAMES")
                .ok()
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|&v| v > 0)
                .unwrap_or(DEFAULT_MAX_ANIMATED_FRAMES);
            let overlay_fps = project_fps.min(30.0);

            let worker_count = permits.len();
            on_progress(OverlayRenderProgress {
                completed_frames: 0,
                total_frames,
                stage_label: if worker_count > 1 {
                    format!(
                        "Rendering {total_frames} overlay frame(s) with {worker_count} pooled Chromium workers"
                    )
                } else {
                    format!("Rendering {total_frames} overlay frame(s) via pooled Chromium")
                },
            });

            let ctx = OverlayRenderContext {
                chrome: &chrome_path,
                brand_tokens: &brand_tokens,
                assets: &assets,
                brand_fonts: &brand_fonts,
                temp_dir: &temp_dir,
                canvas_w: w,
                canvas_h: h,
                gfx_w,
                gfx_h,
                gfx_dpr,
                overlay_fps,
                max_anim_frames,
            };

            if worker_count <= 1 {
                let permit = permits.into_iter().next().expect("at least one permit");
                let mut lease_opt = match core.checkout_or_launch_with_permit(
                    permit,
                    chrome_path.clone(),
                    w,
                    h,
                    1.0,
                    || CdpAuditSession::launch(&chrome_path, w, h, 1.0),
                ) {
                    Ok(lease) => Some(lease),
                    Err(err) => {
                        if core.is_closed() {
                            return Err(err);
                        }
                        tracing::warn!(
                            error = %err,
                            "persistent CDP Chromium session unavailable; falling back to single-shot CLI screenshots"
                        );
                        None
                    }
                };
                let mut completed_frames = 0usize;
                let mut rendered_clips = Vec::with_capacity(overlay_clips.len());
                for (clip_slot, (layer_idx, clip)) in overlay_clips.into_iter().enumerate() {
                    let is_caption = matches!(clip.payload, ClipKind::Caption { .. });
                    let clip_specs = render_single_overlay_clip(
                        &ctx,
                        lease_opt.as_mut().map(|l| &mut l.session_mut().session),
                        clip_slot + 1,
                        clip,
                        || {
                            completed_frames += 1;
                            on_progress(OverlayRenderProgress {
                                completed_frames,
                                total_frames,
                                stage_label: format!(
                                    "Rendering GFX & captions ({completed_frames}/{total_frames} frames)"
                                ),
                            });
                        },
                    )?;
                    rendered_clips.push((layer_idx, is_caption, clip_specs));
                }
                if let Some(mut lease) = lease_opt {
                    lease.mark_healthy();
                }
                return pack_rendered_overlay_runs(rendered_clips, &temp_dir, w, h);
            }

            let queue: Mutex<VecDeque<(usize, usize, &Clip)>> = Mutex::new(
                overlay_clips
                    .into_iter()
                    .enumerate()
                    .map(|(i, (layer_idx, c))| (i + 1, layer_idx, c))
                    .collect(),
            );
            struct RenderedOverlayClip {
                clip_slot: usize,
                layer_idx: usize,
                is_caption: bool,
                specs: Vec<OverlayImageSpec>,
            }
            let results: Mutex<Vec<RenderedOverlayClip>> = Mutex::new(Vec::new());
            let first_error: Mutex<Option<MediaError>> = Mutex::new(None);
            let abort_flag = AtomicBool::new(false);
            let completed_counter = AtomicUsize::new(0);
            let (prog_tx, prog_rx) = mpsc::channel::<OverlayRenderProgress>();

            std::thread::scope(|scope| {
                for permit in permits {
                    let core_ref = &core;
                    let ctx_ref = &ctx;
                    let chrome_ref = &chrome_path;
                    let queue_ref = &queue;
                    let results_ref = &results;
                    let err_ref = &first_error;
                    let abort_ref = &abort_flag;
                    let counter_ref = &completed_counter;
                    let tx = prog_tx.clone();
                    scope.spawn(move || {
                        let mut permit_opt = Some(permit);
                        let mut lease_opt: Option<PooledSessionLease<CdpAuditSession>> = None;
                        let mut cdp_failed = false;
                        let mut worker_failed = false;
                        loop {
                            if abort_ref.load(Ordering::Acquire) {
                                break;
                            }
                            let next_item = queue_ref.lock().ok().and_then(|mut q| q.pop_front());
                            let Some((clip_slot, layer_idx, clip)) = next_item else {
                                break;
                            };
                            if lease_opt.is_none()
                                && !cdp_failed
                                && let Some(p) = permit_opt.take()
                            {
                                match core_ref.checkout_or_launch_with_permit(
                                    p,
                                    chrome_ref.clone(),
                                    w,
                                    h,
                                    1.0,
                                    || CdpAuditSession::launch(chrome_ref, w, h, 1.0),
                                ) {
                                    Ok(lease) => lease_opt = Some(lease),
                                    Err(err) => {
                                        if core_ref.is_closed() {
                                            worker_failed = true;
                                            abort_ref.store(true, Ordering::Release);
                                            if let Ok(mut guard) = err_ref.lock()
                                                && guard.is_none()
                                            {
                                                *guard = Some(err);
                                            }
                                            break;
                                        }
                                        tracing::warn!(
                                            error = %err,
                                            "persistent CDP Chromium worker unavailable; falling back to single-shot CLI screenshots"
                                        );
                                        cdp_failed = true;
                                    }
                                }
                            }
                            let is_caption = matches!(clip.payload, ClipKind::Caption { .. });
                            match render_single_overlay_clip(
                                ctx_ref,
                                lease_opt.as_mut().map(|l| &mut l.session_mut().session),
                                clip_slot,
                                clip,
                                || {
                                    let done = counter_ref.fetch_add(1, Ordering::Relaxed) + 1;
                                    let _ = tx.send(OverlayRenderProgress {
                                        completed_frames: done,
                                        total_frames,
                                        stage_label: format!(
                                            "Rendering GFX & captions ({done}/{total_frames} frames)"
                                        ),
                                    });
                                },
                            ) {
                                Ok(clip_specs) => {
                                    if let Ok(mut guard) = results_ref.lock() {
                                        guard.push(RenderedOverlayClip {
                                            clip_slot,
                                            layer_idx,
                                            is_caption,
                                            specs: clip_specs,
                                        });
                                    }
                                }
                                Err(err) => {
                                    worker_failed = true;
                                    abort_ref.store(true, Ordering::Release);
                                    if let Ok(mut guard) = err_ref.lock()
                                        && guard.is_none()
                                    {
                                        *guard = Some(err);
                                    }
                                    break;
                                }
                            }
                        }
                        if !worker_failed
                            && let Some(mut lease) = lease_opt
                        {
                            lease.mark_healthy();
                        }
                    });
                }
                drop(prog_tx);
                let mut max_completed = 0usize;
                for prog in prog_rx {
                    if prog.completed_frames > max_completed {
                        max_completed = prog.completed_frames;
                        on_progress(prog);
                    }
                }
            });

            if let Some(err) = first_error.into_inner().ok().flatten() {
                return Err(err);
            }
            let mut ordered = results.into_inner().unwrap_or_default();
            ordered.sort_by_key(|item| item.clip_slot);
            let rendered_clips = ordered
                .into_iter()
                .map(|item| (item.layer_idx, item.is_caption, item.specs))
                .collect();
            pack_rendered_overlay_runs(rendered_clips, &temp_dir, w, h)
        })
        .await
        .map_err(|e| MediaError::ProcessFailed(format!("CDP export overlay task join error: {e}")))?
    }
}

impl Drop for CdpAuditSessionPool {
    fn drop(&mut self) {
        self.stop_reaper.cancel();
    }
}

/// Runs a fast single-clip Chromium CDP preflight audit on an unsaved or newly placed GFX clip.
pub fn audit_single_gfx_clip_via_chromium(
    toolchain: &MediaToolchain,
    project: &Project,
    brand_tokens: &BrandTokens,
    saved_assets: &[SavedCodeAsset],
    brand_fonts: &[BrandFontData],
    clip: &Clip,
    fast_preflight: bool,
) -> Result<Option<ClipGfxDomAudit>, MediaError> {
    if !matches!(clip.payload, ClipKind::Gfx { .. })
        || !clip.duration_sec.is_finite()
        || clip.duration_sec <= 0.05
    {
        return Ok(None);
    }
    let env = prepare_cdp_audit_env(toolchain, project, brand_tokens)?;
    let mut worker = env.launch_session()?;

    let ctx = ClipAuditContext {
        brand_tokens,
        saved_assets,
        brand_fonts,
        brand_bg_rgb: env.brand_bg_rgb,
        v_clips: &env.v_clips,
        caption_clips: &env.caption_clips,
        aspect_str: &env.aspect_str,
        is_portrait: env.is_portrait,
        fast_preflight,
    };
    audit_clip_with_session(&mut worker.session, &worker.profile_root, 0, clip, &ctx)
}

#[allow(clippy::too_many_arguments)]
fn audit_project_gfx_via_chromium_with_workers(
    toolchain: &MediaToolchain,
    project: &Project,
    brand_tokens: &BrandTokens,
    saved_assets: &[SavedCodeAsset],
    brand_fonts: &[BrandFontData],
    only_clip_ids: Option<&HashSet<String>>,
    env_workers: Option<usize>,
) -> Result<Vec<ClipGfxDomAudit>, MediaError> {
    let target_clips = collect_audit_target_gfx_clips(project, only_clip_ids);
    if target_clips.is_empty() {
        return Ok(Vec::new());
    }

    let env = prepare_cdp_audit_env(toolchain, project, brand_tokens)?;
    let worker_count = resolve_gfx_audit_worker_count(target_clips.len(), env_workers);

    let ctx = ClipAuditContext {
        brand_tokens,
        saved_assets,
        brand_fonts,
        brand_bg_rgb: env.brand_bg_rgb,
        v_clips: &env.v_clips,
        caption_clips: &env.caption_clips,
        aspect_str: &env.aspect_str,
        is_portrait: env.is_portrait,
        fast_preflight: false,
    };

    run_parallel_audit_pool(
        target_clips,
        worker_count,
        || env.launch_session(),
        |worker, clip_idx, clip| {
            audit_clip_with_session(
                &mut worker.session,
                &worker.profile_root,
                clip_idx,
                clip,
                &ctx,
            )
        },
    )
}

/// Runs the deterministic Chromium CDP DOM, Safe-Zone, Craft, Motion & Pixel-Sampled WCAG AA
/// Contrast Audit (F3 + F4) across active `Gfx` clips on `G1` and `Text` tracks (e.g. `T2`)
/// without writing HTML/PNG audit artifacts to disk.
pub fn audit_project_gfx_via_chromium(
    toolchain: &MediaToolchain,
    project: &Project,
    brand_tokens: &BrandTokens,
    saved_assets: &[SavedCodeAsset],
    brand_fonts: &[BrandFontData],
    only_clip_ids: Option<&HashSet<String>>,
) -> Result<Vec<ClipGfxDomAudit>, MediaError> {
    let env_workers = std::env::var("SOLARIS_GFX_WORKERS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok());
    audit_project_gfx_via_chromium_with_workers(
        toolchain,
        project,
        brand_tokens,
        saved_assets,
        brand_fonts,
        only_clip_ids,
        env_workers,
    )
}

fn evaluate_motion_assertions(
    session: &mut ChromiumCdpSession,
    clip_duration_sec: f64,
    assertions: &[solaris_core_ir::MotionAssertion],
) -> Result<Vec<GfxDomAuditFinding>, MediaError> {
    let mut findings = Vec::new();
    for assertion in assertions {
        let t = assertion
            .visible_at_sec
            .filter(|v| v.is_finite())
            .unwrap_or(clip_duration_sec * 0.5)
            .clamp(0.0, clip_duration_sec.max(0.0));
        session.evaluate_js(&format!(
            "window.__solarisSeek({t:.6}); void document.body.offsetHeight;"
        ))?;
        let sel_json = serde_json::to_string(&assertion.selector).unwrap_or_else(|_| "\"\"".into());
        let js = format!(
            r#"(() => {{
  const el = document.querySelector({sel_json});
  if (!el) return {{ found: false, visible: false, opacity: 0, overflow: false }};
  const cs = getComputedStyle(el);
  const r = el.getBoundingClientRect();
  const opacity = parseFloat(cs.opacity || "1");
  const visible = cs.display !== "none" && cs.visibility !== "hidden" && r.width > 0 && r.height > 0;
  const overflow = el.scrollWidth > el.clientWidth + 1
    || el.scrollHeight > el.clientHeight + 1
    || r.left < -1
    || r.top < -1
    || r.right > window.innerWidth + 1
    || r.bottom > window.innerHeight + 1;
  return {{
    found: true,
    visible,
    opacity: Number.isFinite(opacity) ? opacity : 1,
    overflow
  }};
}})()"#
        );
        let eval_res = session.evaluate_js(&js)?;
        let val = eval_res
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or_default();
        let found = val.get("found").and_then(|v| v.as_bool()).unwrap_or(false);
        if !found {
            findings.push(GfxDomAuditFinding {
                code: "motion-assertion-missing".to_string(),
                severity: QaSeverity::Issue,
                timestamp_sec: t,
                selector: assertion.selector.clone(),
                message: format!(
                    "Motion assertion failed at {t:.2}s: selector '{}' not found in DOM.",
                    assertion.selector
                ),
                fix_hint: format!(
                    "Ensure element matching '{}' exists in the GFX template.",
                    assertion.selector
                ),
                measured_ratio: None,
                suggested_color: None,
            });
            continue;
        }
        let visible = val
            .get("visible")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let opacity = val.get("opacity").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let overflow = val
            .get("overflow")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        if !visible {
            findings.push(GfxDomAuditFinding {
                code: "motion-assertion-hidden".to_string(),
                severity: QaSeverity::Issue,
                timestamp_sec: t,
                selector: assertion.selector.clone(),
                message: format!(
                    "Motion assertion failed at {t:.2}s: '{}' is not visible (display:none, visibility:hidden, or zero box).",
                    assertion.selector
                ),
                fix_hint: format!(
                    "Make '{}' visible by {t:.2}s in the GSAP timeline or CSS.",
                    assertion.selector
                ),
                measured_ratio: None,
                suggested_color: None,
            });
        }
        if let Some(min_op) = assertion.min_opacity
            && opacity + 1e-4 < min_op
        {
            findings.push(GfxDomAuditFinding {
                code: "motion-assertion-opacity".to_string(),
                severity: QaSeverity::Issue,
                timestamp_sec: t,
                selector: assertion.selector.clone(),
                message: format!(
                    "Motion assertion failed at {t:.2}s: '{}' opacity {opacity:.2} < min_opacity {min_op:.2}.",
                    assertion.selector
                ),
                fix_hint: format!(
                    "Adjust reveal timing so '{}' reaches opacity >= {min_op:.2} by {t:.2}s.",
                    assertion.selector
                ),
                measured_ratio: Some(opacity),
                suggested_color: None,
            });
        }
        if assertion.no_overflow && overflow {
            findings.push(GfxDomAuditFinding {
                code: "motion-assertion-overflow".to_string(),
                severity: QaSeverity::Issue,
                timestamp_sec: t,
                selector: assertion.selector.clone(),
                message: format!(
                    "Motion assertion failed at {t:.2}s: '{}' overflows its container or viewport.",
                    assertion.selector
                ),
                fix_hint: format!(
                    "Reduce font size, padding, or width on '{}' so it fits without overflow.",
                    assertion.selector
                ),
                measured_ratio: None,
                suggested_color: None,
            });
        }
    }
    Ok(findings)
}

fn aggregate_clip_samples(
    duration_sec: f64,
    is_dynamic: bool,
    is_full_canvas: bool,
    has_video_backdrop: bool,
    sample_times_sec: Vec<f64>,
    samples: &[(f64, JsAuditSample)],
    raw_contrast_findings: Vec<GfxDomAuditFinding>,
) -> GfxDomAuditReport {
    let mut findings: Vec<GfxDomAuditFinding> = Vec::new();
    let first_frame_ink_ratio = samples.first().map(|(_, s)| s.ink_ratio).unwrap_or(0.0);
    let is_floating_over_video = has_video_backdrop && !is_full_canvas;

    // 1. First frame empty check at t = 0.0 (skipped for floating overlays over video,
    // which intentionally fade in from opacity: 0 instead of snapping harshly on frame 0).
    if !is_floating_over_video
        && let Some((t0, s0)) = samples.first()
        && *t0 <= 0.05
        && (!s0.painted || s0.ink_ratio < 0.0002)
    {
        findings.push(GfxDomAuditFinding {
            code: "first_frame_empty".to_string(),
            severity: if is_full_canvas {
                QaSeverity::Issue
            } else {
                QaSeverity::Warning
            },
            timestamp_sec: *t0,
            selector: ".clip".to_string(),
            message: format!(
                "Frame 0 has no visible foreground ink (first_frame_ink_ratio={:.4}).",
                s0.ink_ratio
            ),
            fix_hint: "Have the primary headline or hero visual visible at t=0 (opacity >= 0.85) instead of fading in from opacity: 0.".to_string(),
            suggested_color: None,
            measured_ratio: Some((s0.ink_ratio * 1000.0).round() / 1000.0),
        });
    }

    // 2. Collapse instant DOM/layout findings across timestamps
    #[derive(Clone)]
    struct AggInstant {
        first_t: f64,
        last_t: f64,
        count: usize,
        finding: JsInstantFinding,
    }
    let mut grouped: HashMap<(String, String), AggInstant> = HashMap::new();
    for (t, sample) in samples {
        for f in &sample.instant_findings {
            let key = (f.code.clone(), f.selector.clone());
            grouped
                .entry(key)
                .and_modify(|e| {
                    e.last_t = *t;
                    e.count += 1;
                })
                .or_insert_with(|| AggInstant {
                    first_t: *t,
                    last_t: *t,
                    count: 1,
                    finding: f.clone(),
                });
        }
    }
    let mut safe_zone_by_edge: HashMap<String, (f64, Vec<String>, String)> = HashMap::new();
    for ((code, _), agg) in grouped {
        let held_sec = agg.last_t - agg.first_t;
        if code == "outside_safe_zone" {
            let edge_key = agg
                .finding
                .message
                .rsplit_once('(')
                .map(|(_, tail)| tail.trim_end_matches('.').to_string())
                .unwrap_or_else(|| "edge)".to_string());
            safe_zone_by_edge
                .entry(edge_key)
                .and_modify(|(first_t, sels, _)| {
                    *first_t = first_t.min(agg.first_t);
                    if !sels.contains(&agg.finding.selector) {
                        sels.push(agg.finding.selector.clone());
                    }
                })
                .or_insert_with(|| {
                    (
                        agg.first_t,
                        vec![agg.finding.selector.clone()],
                        agg.finding.fix_hint.clone(),
                    )
                });
            continue;
        }
        let severity = match code.as_str() {
            "unreplaced_placeholder" => QaSeverity::Issue,
            "dom_overlap" => {
                if is_dynamic && samples.len() >= 2 && agg.count < 2 && held_sec < 0.45 {
                    continue;
                }
                if !is_dynamic || (agg.count >= 2 && held_sec >= 0.45) {
                    QaSeverity::Issue
                } else {
                    QaSeverity::Warning
                }
            }
            "text_below_floor" => {
                if is_dynamic && samples.len() >= 2 && agg.count < 2 && held_sec < 0.45 {
                    continue;
                }
                QaSeverity::Warning
            }
            _ => {
                if agg.finding.severity.eq_ignore_ascii_case("issue") {
                    QaSeverity::Issue
                } else {
                    QaSeverity::Warning
                }
            }
        };
        findings.push(GfxDomAuditFinding {
            code,
            severity,
            timestamp_sec: agg.first_t,
            selector: agg.finding.selector,
            message: agg.finding.message,
            fix_hint: agg.finding.fix_hint,
            suggested_color: None,
            measured_ratio: None,
        });
    }
    for (edge_key, (first_t, mut sels, fix_hint)) in safe_zone_by_edge {
        sels.sort();
        let primary = sels.first().cloned().unwrap_or_else(|| ".clip".to_string());
        let suffix = if sels.len() > 1 {
            format!(" (+{} more)", sels.len() - 1)
        } else {
            String::new()
        };
        findings.push(GfxDomAuditFinding {
            code: "outside_safe_zone".to_string(),
            severity: QaSeverity::Warning,
            timestamp_sec: first_t,
            selector: primary.clone(),
            message: format!(
                "Foreground element {primary}{suffix} crosses safe margin ({edge_key}."
            ),
            fix_hint,
            suggested_color: None,
            measured_ratio: None,
        });
    }

    // 3. Contrast persistence collapse
    let mut contrast_grouped: HashMap<String, (usize, GfxDomAuditFinding)> = HashMap::new();
    for cf in raw_contrast_findings {
        contrast_grouped
            .entry(cf.selector.clone())
            .and_modify(|(cnt, _)| *cnt += 1)
            .or_insert((1, cf));
    }
    for (_, (count, mut cf)) in contrast_grouped {
        if is_dynamic && samples.len() >= 2 && count < 2 {
            cf.severity = QaSeverity::Warning;
        }
        findings.push(cf);
    }

    // 4. Static span / dead_stretch / sweep_static (only on dynamic clips)
    let mut max_static_span = 0.0_f64;
    if is_dynamic && samples.len() >= 2 {
        let mut run_start = samples[0].0;
        let mut prev_sig = samples[0].1.quantized_sig.as_str();
        for (t, sample) in &samples[1..] {
            if sample.quantized_sig == prev_sig {
                let effective_end = if duration_sec >= 6.5 {
                    (*t).min((duration_sec - 2.5).max(run_start))
                } else {
                    *t
                };
                max_static_span = max_static_span.max(effective_end - run_start);
            } else {
                run_start = *t;
                prev_sig = sample.quantized_sig.as_str();
            }
        }
        let dead_stretch_thresh = if is_floating_over_video { 4.5 } else { 3.0 };
        if max_static_span > dead_stretch_thresh {
            findings.push(GfxDomAuditFinding {
                code: "dead_stretch".to_string(),
                severity: QaSeverity::Warning,
                timestamp_sec: run_start,
                selector: ".clip".to_string(),
                message: format!(
                    "Scene is visually static for {max_static_span:.1}s (> {dead_stretch_thresh:.1}s dead stretch)."
                ),
                fix_hint: format!(
                    "Add subtle continuous deterministic GSAP motion (ambient drift, stroke-dashoffset pulse, or scale push) so no span stays frozen > {dead_stretch_thresh:.1}s."
                ),
                suggested_color: None,
                measured_ratio: None,
            });
        }

        let first_raw = &samples[0].1.raw_sig;
        if duration_sec >= 3.0 && samples.iter().all(|(_, s)| &s.raw_sig == first_raw) {
            let stuck_clock = samples.iter().any(|(_, s)| s.anim_pending);
            findings.push(GfxDomAuditFinding {
                code: "sweep_static".to_string(),
                severity: if stuck_clock {
                    QaSeverity::Issue
                } else {
                    QaSeverity::Warning
                },
                timestamp_sec: 0.0,
                selector: ".clip".to_string(),
                message: "Timeline did not change across sampled timestamps under window.__solarisSeek(t).".to_string(),
                fix_hint: "Register paused GSAP timelines in window.__timelines = { main: tl } or drive frame state in window.__solarisOnSeek(t, duration).".to_string(),
                suggested_color: None,
                measured_ratio: None,
            });
        }
    }

    // 5. Reading-time floor (line_unread) across dynamic scenes
    if is_dynamic && samples.len() >= 3 {
        let mut block_spans: HashMap<String, (String, usize, f64, f64)> = HashMap::new();
        for (idx, (t, sample)) in samples.iter().enumerate() {
            let next_t = samples
                .get(idx + 1)
                .map(|(nt, _)| *nt)
                .unwrap_or(duration_sec);
            let dt = (next_t - *t).max(0.0);
            for blk in &sample.readable_blocks {
                if !blk.visible {
                    continue;
                }
                block_spans
                    .entry(blk.selector.clone())
                    .and_modify(|(_, _, first_t, total_held)| {
                        *first_t = first_t.min(*t);
                        *total_held += dt;
                    })
                    .or_insert_with(|| (blk.text.clone(), blk.words, *t, dt));
            }
        }
        for (sel, (text, words, first_t, held)) in block_spans {
            if words == 0 {
                continue;
            }
            let target = 0.5 + 0.3 * (words as f64);
            let floor = if words <= 2 { 0.4 } else { 0.75 * target };
            if duration_sec >= floor && held + 0.04 < floor {
                findings.push(GfxDomAuditFinding {
                    code: "line_unread".to_string(),
                    severity: QaSeverity::Warning,
                    timestamp_sec: first_t,
                    selector: sel.clone(),
                    message: format!(
                        "Text '{text}' ({words} words) is visible for {held:.2}s, below {floor:.2}s reading floor."
                    ),
                    fix_hint: format!(
                        "Extend hold duration for {sel} to >= {target:.2}s (0.5s + 0.3s * words) or shorten copy."
                    ),
                    suggested_color: None,
                    measured_ratio: None,
                });
            }
        }
    }

    // 6. Rotation pivot drift & SVG off-pivot rotation (Kasa circle fit)
    if is_dynamic && samples.len() >= 3 {
        let short_side = samples[0].1.inner_w.min(samples[0].1.inner_h);
        let mut rot_tracks: HashMap<String, Vec<(f64, f64, f64, f64)>> = HashMap::new();
        for (_, sample) in samples {
            for rb in &sample.rotating_boxes {
                rot_tracks.entry(rb.selector.clone()).or_default().push((
                    rb.cx,
                    rb.cy,
                    rb.angle_deg,
                    rb.long_side,
                ));
            }
        }
        for (sel, pts) in rot_tracks {
            if pts.len() < 3 {
                continue;
            }
            let angles: Vec<f64> = pts.iter().map(|p| p.2).collect();
            let angle_spread = unwrap_angle_spread_deg(&angles);
            if angle_spread <= 25.0 {
                continue;
            }
            // Oscillating gait/sway (`reversals >= 2`) or straight-line linear translation with modest tilt
            // is intentional walking/bobbing rather than off-origin orbital rotation drift.
            let reversals = count_angle_reversals(&angles);
            let (fx, fy, _, _) = pts[0];
            let (lx, ly, _, _) = pts[pts.len() - 1];
            let chord = (lx - fx).hypot(ly - fy);
            let max_perp = if chord > 1e-3 {
                pts.iter()
                    .map(|&(px, py, _, _)| {
                        ((ly - fy) * px - (lx - fx) * py + lx * fy - ly * fx).abs() / chord
                    })
                    .fold(0.0_f64, f64::max)
            } else {
                0.0
            };
            if reversals >= 2 || (angle_spread < 50.0 && chord > 80.0 && max_perp <= 0.03 * chord) {
                continue;
            }
            let mut max_drift = 0.0_f64;
            let (cx0, cy0, _, _) = pts[0];
            for &(cx, cy, _, _) in &pts[1..] {
                max_drift = max_drift.max((cx - cx0).hypot(cy - cy0));
            }
            let mut longs: Vec<f64> = pts.iter().map(|p| p.3).collect();
            longs.sort_by(f64::total_cmp);
            let median_long = longs[longs.len() / 2];
            let drift_thresh = (0.10 * median_long).max(0.02 * short_side);
            if max_drift > drift_thresh {
                findings.push(GfxDomAuditFinding {
                    code: "rotation_pivot_drift".to_string(),
                    severity: QaSeverity::Warning,
                    timestamp_sec: samples[0].0,
                    selector: sel.clone(),
                    message: format!(
                        "Rotating element {sel} center drifts {max_drift:.1}px during rotation."
                    ),
                    fix_hint: format!(
                        "Set transform-origin: center center (or svgOrigin matching center) on {sel}."
                    ),
                    suggested_color: None,
                    measured_ratio: None,
                });
            }
        }
    }

    if is_dynamic && samples.len() >= 5 {
        type SvgPointerPoint = (f64, f64, f64, f64, f64, f64);
        let mut ptr_tracks: HashMap<(String, String), Vec<SvgPointerPoint>> = HashMap::new();
        let mut hubs_by_svg: HashMap<String, Vec<(f64, f64)>> = HashMap::new();
        for (_, sample) in samples {
            for h in &sample.svg_hubs {
                let key = if h.svg_key.is_empty() {
                    "svg".to_string()
                } else {
                    h.svg_key.clone()
                };
                hubs_by_svg.entry(key).or_default().push((h.hx, h.hy));
            }
            for sp in &sample.svg_pointers {
                let svg_key = if sp.svg_key.is_empty() {
                    "svg".to_string()
                } else {
                    sp.svg_key.clone()
                };
                ptr_tracks
                    .entry((svg_key, sp.selector.clone()))
                    .or_default()
                    .push((sp.ax, sp.ay, sp.bx, sp.by, sp.angle_deg, sp.len));
            }
        }
        let concentric_hubs: HashMap<String, (f64, f64)> = hubs_by_svg
            .into_iter()
            .filter_map(|(svg_key, hubs)| {
                if hubs.is_empty() {
                    return None;
                }
                let hx = hubs.iter().map(|h| h.0).sum::<f64>() / (hubs.len() as f64);
                let hy = hubs.iter().map(|h| h.1).sum::<f64>() / (hubs.len() as f64);
                let max_spread = hubs
                    .iter()
                    .map(|&(x, y)| (x - hx).hypot(y - hy))
                    .fold(0.0_f64, f64::max);
                // Scattered circles (e.g. walker heads / graph nodes) do not form a dial hub.
                (max_spread <= 16.0).then_some((svg_key, (hx, hy)))
            })
            .collect();
        for ((svg_key, sel), pts) in ptr_tracks {
            let Some(&(hx, hy)) = concentric_hubs.get(&svg_key) else {
                continue;
            };
            if pts.len() < 5 {
                continue;
            }
            let angles: Vec<f64> = pts.iter().map(|p| p.4).collect();
            if unwrap_angle_spread_deg(&angles) <= 20.0 {
                continue;
            }
            let a_pts: Vec<(f64, f64)> = pts.iter().map(|p| (p.0, p.1)).collect();
            let b_pts: Vec<(f64, f64)> = pts.iter().map(|p| (p.2, p.3)).collect();
            let mut lens: Vec<f64> = pts.iter().map(|p| p.5).collect();
            lens.sort_by(f64::total_cmp);
            let median_len = lens[lens.len() / 2];

            let fit = kasa_circle_fit(&b_pts).or_else(|| kasa_circle_fit(&a_pts));
            if let Some((px, py, r, rms)) = fit
                && rms <= 0.08 * r
            {
                let hub_dist = (px - hx).hypot(py - hy);
                if hub_dist > 0.35 * median_len {
                    findings.push(GfxDomAuditFinding {
                        code: "off_pivot_rotation".to_string(),
                        severity: QaSeverity::Warning,
                        timestamp_sec: samples[0].0,
                        selector: sel.clone(),
                        message: format!(
                            "Rotating SVG element {sel} pivots {hub_dist:.1}px away from dial hub."
                        ),
                        fix_hint: format!(
                            "Set explicit svgOrigin matching the dial hub on {sel} so it rotates cleanly around center."
                        ),
                        suggested_color: None,
                        measured_ratio: None,
                    });
                }
            }
        }
    }

    GfxDomAuditReport {
        sample_times_sec,
        findings,
        first_frame_ink_ratio: (first_frame_ink_ratio * 10_000.0).round() / 10_000.0,
        static_span_sec: (max_static_span * 100.0).round() / 100.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use solaris_core_ir::{
        AspectPreset, AudioSettings, CaptionWord, GfxInstance, Track, Transform2D,
    };

    fn track_mut<'a>(project: &'a mut Project, id: &str) -> &'a mut Track {
        std::sync::Arc::make_mut(
            project
                .tracks
                .iter_mut()
                .find(|t| t.id == id)
                .unwrap_or_else(|| panic!("missing track '{id}'")),
        )
    }

    fn test_file_uri(path: &Path) -> String {
        let canon = fs::canonicalize(path).expect("test path must canonicalize");
        let raw = canon.to_string_lossy();
        let normalized = raw.replace('\\', "/");
        let trimmed = normalized.trim_start_matches('/');
        let mut encoded = String::with_capacity(trimmed.len() + 16);
        encoded.push_str("file:///");
        for (idx, seg) in trimmed.split('/').enumerate() {
            if idx > 0 {
                encoded.push('/');
            }
            if idx == 0
                && seg.len() == 2
                && seg.as_bytes()[0].is_ascii_alphabetic()
                && seg.as_bytes()[1] == b':'
            {
                encoded.push_str(seg);
                continue;
            }
            for &b in seg.as_bytes() {
                if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                    encoded.push(b as char);
                } else {
                    encoded.push_str(&format!("%{b:02X}"));
                }
            }
        }
        encoded
    }

    #[test]
    fn builds_offline_html_with_csp_gsap_sora_brand_fonts_and_dom_load_seek() {
        let tokens = BrandTokens {
            bg: "#080404".into(),
            surface: "#1A0E0E".into(),
            ink: "#F7F5EF".into(),
            accent: "#F05A00".into(),
            accent_secondary: "#F7B733".into(),
            font_display: "CustomBrand".into(),
            font_body: "Sora".into(),
        };
        let fonts = vec![
            BrandFontData {
                family: "CustomBrand".into(),
                mime: "font/woff2".into(),
                data_base64: "AAAA\nBBBB==".into(),
            },
            // Malicious base64 / mime must be rejected strictly
            BrandFontData {
                family: "EvilB64".into(),
                mime: "font/woff2".into(),
                data_base64: "AAAA\") ; background: url(http://evil)".into(),
            },
            BrandFontData {
                family: "EvilMime".into(),
                mime: "font/woff2;evil".into(),
                data_base64: "AAAA".into(),
            },
        ];
        let doc = build_overlay_html("<div>Hello</div>", &tokens, &fonts, 2.0, 0.5);
        assert!(doc.contains("Content-Security-Policy"));
        assert!(doc.contains("default-src 'none'"));
        assert!(doc.contains("font-family: \"Sora\""));
        assert!(
            doc.contains("font-family: \"Sora\";\n  font-style: normal;\n  font-weight: 100 800;")
        );
        // Unreferenced optional offline fonts are omitted to keep per-overlay HTML lean
        assert!(!doc.contains("font-family: \"Instrument Serif\""));
        assert!(!doc.contains("font-family: \"Inter\""));
        assert!(!doc.contains("font-family: \"JetBrains Mono\""));

        let multi_font_doc = build_overlay_html(
            "<div style=\"font-family:'Instrument Serif','Inter','JetBrains Mono',monospace\">Hi</div>",
            &tokens,
            &fonts,
            2.0,
            0.5,
        );
        assert!(multi_font_doc.contains(
            "font-family: \"Instrument Serif\";\n  font-style: normal;\n  font-weight: 400;"
        ));
        assert!(multi_font_doc.contains(
            "font-family: \"Instrument Serif\";\n  font-style: italic;\n  font-weight: 400;"
        ));
        assert!(
            multi_font_doc.contains(
                "font-family: \"Inter\";\n  font-style: normal;\n  font-weight: 100 900;"
            )
        );
        assert!(multi_font_doc.contains(
            "font-family: \"JetBrains Mono\";\n  font-style: normal;\n  font-weight: 100 800;"
        ));
        assert!(doc.contains("font-family: \"CustomBrand\""));
        assert!(doc.contains("data:font/woff2;base64,AAAABBBB=="));
        assert!(!doc.contains("EvilB64"));
        assert!(!doc.contains("EvilMime"));
        assert!(doc.contains("window.__solarisSeek"));
        assert!(doc.contains("window.__solarisDuration = DURATION"));
        assert!(doc.contains("AUTHORED_DURATION"));
        assert!(doc.contains("DOMContentLoaded"));
        assert!(doc.contains("window.addEventListener(\"load\""));
        assert!(doc.contains("globalTimeline.pause"));
        assert!(doc.len() > 50_000, "expected vendored GSAP + Sora inlined");
    }

    #[test]
    fn bundled_font_selection_matches_shared_parity_matrix_and_rejects_false_positives() {
        let base_tokens = BrandTokens {
            bg: "#080404".into(),
            surface: "#1A0E0E".into(),
            ink: "#F7F5EF".into(),
            accent: "#F05A00".into(),
            accent_secondary: "#F7B733".into(),
            font_display: "Sora".into(),
            font_body: "Sora".into(),
        };

        type FontParityCase<'a> = (&'a str, &'a str, Option<(&'a str, &'a str)>, &'a [&'a str]);

        // Genuine font references across inline style, <style>, var(...), font: shorthand, JS fontFamily, and brandTokens
        let genuine_cases: &[FontParityCase<'_>] = &[
            (
                "quoted inline names",
                r#"<div style="font-family: 'Instrument Serif', 'Inter', 'JetBrains Mono'">Hi</div>"#,
                None,
                &[
                    "sora",
                    "instrument-serif-normal",
                    "instrument-serif-italic",
                    "inter",
                    "jetbrains-mono",
                ],
            ),
            (
                "unquoted names and extra internal spaces",
                r#"<div style="font-family:   Instrument   Serif , Inter , JetBrains ">Hi</div>"#,
                None,
                &[
                    "sora",
                    "instrument-serif-normal",
                    "instrument-serif-italic",
                    "inter",
                    "jetbrains-mono",
                ],
            ),
            (
                "style block with media query, comments, and !important",
                r#"<style>@media (min-width: 100px) { .t { /* comment */ font-family: "Instrument Serif", serif !important; font-size: 48px; } }</style><div class="t">Hi</div>"#,
                None,
                &["sora", "instrument-serif-normal", "instrument-serif-italic"],
            ),
            (
                "var fallback chain single and nested",
                r#"<div style="font-family: var(--brand-font-display, 'Instrument Serif', serif);"><span style="font-family: var(--a, var(--b, 'JetBrains Mono'), monospace)">Code</span></div>"#,
                None,
                &[
                    "sora",
                    "instrument-serif-normal",
                    "instrument-serif-italic",
                    "jetbrains-mono",
                ],
            ),
            (
                "font shorthand with weight, size/line-height, clamp, and keyword",
                r#"<style>.a { font: italic 700 24px/1.2 'Instrument Serif', serif; } .b { font: 600 1.5rem / 1.4 "JetBrains Mono", monospace; } .c { font: bold clamp(16px, 4vw, 32px)/1.1 Inter, sans-serif !important; }</style>"#,
                None,
                &[
                    "sora",
                    "instrument-serif-normal",
                    "instrument-serif-italic",
                    "inter",
                    "jetbrains-mono",
                ],
            ),
            (
                "font shorthand keyword size",
                r#"<div style="font: medium/1.5 serif">Hi</div>"#,
                None,
                &["sora", "instrument-serif-normal", "instrument-serif-italic"],
            ),
            (
                "js fontFamily property assignments",
                r#"<script>el.style.fontFamily = "'Inter', sans-serif"; gsap.set(el, { fontFamily: "'Instrument Serif', Georgia, serif" }); el.style["fontFamily"] = `'JetBrains Mono', monospace`;</script>"#,
                None,
                &[
                    "sora",
                    "instrument-serif-normal",
                    "instrument-serif-italic",
                    "inter",
                    "jetbrains-mono",
                ],
            ),
            (
                "interpolated quoted font prop in style attribute",
                r#"<div style="font-family: &#39;Instrument Serif&#39;, sans-serif">Hi</div>"#,
                None,
                &["sora", "instrument-serif-normal", "instrument-serif-italic"],
            ),
            (
                "brand tokens display and body",
                r#"<div>Simple clip</div>"#,
                Some(("Instrument Serif", "Inter")),
                &[
                    "sora",
                    "instrument-serif-normal",
                    "instrument-serif-italic",
                    "inter",
                ],
            ),
            (
                "brand token jetbrains mono",
                r#"<div>Simple clip</div>"#,
                Some(("JetBrains Mono", "Sora")),
                &["sora", "jetbrains-mono"],
            ),
        ];

        for (label, html, token_override, expected) in genuine_cases {
            let mut tokens = base_tokens.clone();
            if let Some((display, body)) = token_override {
                tokens.font_display = (*display).to_string();
                tokens.font_body = (*body).to_string();
            }
            let actual = select_bundled_font_ids(html, &tokens);
            assert_eq!(actual, *expected, "parity case failed: {label}");
        }

        // False-positive traps and regression checks
        let trap_cases: &[(&str, &str)] = &[
            (
                "sans-serif in font-family",
                r#"<div style="font-family: 'Sora', sans-serif;">Hello</div>"#,
            ),
            (
                "pointer-events:none",
                r#"<div style="position:fixed;inset:0;pointer-events:none;"></div>"#,
            ),
            (
                "class names and HTML attributes",
                r#"<div class="ehs-serif inter-card" id="monospace-box" data-font="Instrument Serif">Hello</div>"#,
            ),
            (
                "interpolated visible body copy",
                r#"<div>Interactive interface with serif and inter and monospace typography</div>"#,
            ),
            (
                "literal font-family text inside body node",
                r#"<div>font-family: 'Inter', 'Instrument Serif', monospace;</div>"#,
            ),
            (
                "non-family font-* properties",
                r#"<style>.x { font-size: 16px; font-weight: 700; font-style: italic; pointer-events: none; }</style>"#,
            ),
            (
                "HTML, CSS, and JS comments plus JS equality check",
                r#"<!-- <div style="font-family: 'Inter', serif"></div> --><style>/* font-family: 'Instrument Serif', Inter, monospace; */</style><script>// el.style.fontFamily = 'Inter';
if (el.style.fontFamily === 'Instrument Serif') { const s = "interactive serif"; }</script>"#,
            ),
        ];

        for (label, html) in trap_cases {
            let actual = select_bundled_font_ids(html, &base_tokens);
            assert_eq!(actual, vec!["sora"], "false-positive trap failed: {label}");
            let css = bundled_fonts_css_for(html, &base_tokens);
            assert!(css.contains("font-family: \"Sora\""));
            assert!(!css.contains("font-family: \"Instrument Serif\""));
            assert!(!css.contains("font-family: \"Inter\""));
            assert!(!css.contains("font-family: \"JetBrains Mono\""));
        }

        // Interpolated prop text containing interactive/interface/inter/serif must not trigger embeds
        let interpolated = interpolate_props(
            r#"<div class="clip" style="font-family:var(--brand-font-display,Sora),sans-serif;">{{headline}}</div>"#,
            &serde_json::json!({ "headline": "Interactive Interface Serif Style" }),
            PropInterpolationOptions {
                escape_html: true,
                skip_invalid_span: false,
            },
        );
        assert_eq!(
            select_bundled_font_ids(&interpolated, &base_tokens),
            vec!["sora"]
        );
    }

    #[test]
    fn starter_assets_font_selection_and_before_after_byte_reduction_benchmark() {
        let assets = solaris_core_ir::starter_assets::starter_code_assets();
        assert_eq!(assets.len(), 30);

        let tokens = BrandTokens {
            bg: "#080404".into(),
            surface: "#1A0E0E".into(),
            ink: "#F7F5EF".into(),
            accent: "#F05A00".into(),
            accent_secondary: "#F7B733".into(),
            font_display: "Sora".into(),
            font_body: "Sora".into(),
        };
        let faces = bundled_font_faces();

        let legacy_bundled_fonts_css_for =
            |body_html: &str, brand_tokens: &BrandTokens| -> String {
                let haystack = format!(
                    "{body_html}\n{}\n{}",
                    brand_tokens.font_display, brand_tokens.font_body
                )
                .to_ascii_lowercase();
                let mut blocks: Vec<&str> = vec![faces.sora.as_str()];
                if haystack.contains("instrument serif") || haystack.contains("serif") {
                    blocks.push(faces.instrument_serif.as_str());
                }
                if haystack.contains("inter") {
                    blocks.push(faces.inter.as_str());
                }
                if haystack.contains("jetbrains") || haystack.contains("monospace") {
                    blocks.push(faces.jetbrains_mono.as_str());
                }
                blocks.join("\n")
            };

        let expected_instrument_serif_b64_bytes = BASE64_STANDARD
            .encode(INSTRUMENT_SERIF_REGULAR_WOFF2_BYTES)
            .len()
            + BASE64_STANDARD
                .encode(INSTRUMENT_SERIF_ITALIC_WOFF2_BYTES)
                .len();
        let expected_inter_b64_bytes = BASE64_STANDARD.encode(INTER_WOFF2_BYTES).len();
        assert_eq!(expected_instrument_serif_b64_bytes, 57_548);
        assert_eq!(expected_inter_b64_bytes, 64_344);

        let instrument_serif_block_savings = faces.instrument_serif.len() + 1; // +1 for '\n' joiner
        let inter_block_savings = faces.inter.len() + 1;

        for asset in &assets {
            let body_html = interpolate_props(
                &asset.html_source,
                &asset.default_props,
                PropInterpolationOptions {
                    escape_html: true,
                    skip_invalid_span: false,
                },
            );
            let actual_ids = select_bundled_font_ids(&body_html, &tokens);

            let expected_ids: Vec<&str> = match asset.id.as_str() {
                "lower-third-solar" | "prompt-composer-card" | "editorial-profile-pill" => {
                    vec!["sora", "inter", "jetbrains-mono"]
                }
                "film-vignette-frame" => vec!["sora"],
                "magazine-frame-border" => vec![
                    "sora",
                    "instrument-serif-normal",
                    "instrument-serif-italic",
                    "jetbrains-mono",
                ],
                "kinetic-hook-title" => vec![
                    "sora",
                    "instrument-serif-normal",
                    "instrument-serif-italic",
                    "inter",
                ],
                "quote-spotlight-card" => {
                    vec!["sora", "instrument-serif-normal", "instrument-serif-italic"]
                }
                "editorial-headline-split" => vec![
                    "sora",
                    "instrument-serif-normal",
                    "instrument-serif-italic",
                    "inter",
                    "jetbrains-mono",
                ],
                "code-diff-card" | "terminal-command-card" => vec!["sora", "jetbrains-mono"],
                _ => vec!["sora"],
            };
            assert_eq!(
                actual_ids, expected_ids,
                "unexpected bundled fonts for starter asset '{}'",
                asset.id
            );

            let baseline_css = legacy_bundled_fonts_css_for(&body_html, &tokens);
            let new_css = bundled_fonts_css_for(&body_html, &tokens);
            let new_doc =
                build_overlay_html(&body_html, &tokens, &[], asset.default_duration_sec, 0.0);
            let baseline_doc_len = new_doc.len() - new_css.len() + baseline_css.len();
            let byte_reduction = baseline_doc_len.saturating_sub(new_doc.len());

            match asset.id.as_str() {
                "lower-third-solar" | "prompt-composer-card" | "editorial-profile-pill" => {
                    assert_eq!(
                        byte_reduction, instrument_serif_block_savings,
                        "expected Instrument Serif removal on '{}'",
                        asset.id
                    );
                    assert!(byte_reduction >= 57_548);
                }
                "film-vignette-frame" | "magazine-frame-border" => {
                    assert_eq!(
                        byte_reduction, inter_block_savings,
                        "expected Inter removal on '{}'",
                        asset.id
                    );
                    assert!(byte_reduction >= 64_344);
                }
                _ => {
                    assert_eq!(
                        byte_reduction, 0,
                        "expected zero size delta on unaffected asset '{}'",
                        asset.id
                    );
                }
            }
        }
    }

    #[test]
    fn resolves_saved_asset_preserves_js_braces_and_safe_zone_captions() {
        let asset = SavedCodeAsset {
            id: "stat-card-solar".into(),
            name: "Stat Card".into(),
            category: "cards".into(),
            tags: vec![],
            props_schema: serde_json::json!({}),
            default_props: serde_json::json!({ "value": "10 HRS", "label": "SAVED" }),
            html_source: "<div>{{value}} - {{label}}</div><script>const obj = {{a: 1}};</script>"
                .into(),
            default_duration_sec: 3.0,
            created_at: Utc::now(),
        };
        let gfx_clip = Clip {
            id: "g1".into(),
            label: "Stat".into(),
            start_sec: 0.0,
            duration_sec: 3.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: Some("stat-card-solar".into()),
                    props: serde_json::json!({ "value": "99%" }),
                    inline_html: None,
                    motion_assertions: Vec::new(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        };
        let resolved = resolve_gfx_body_html(&gfx_clip, &[asset]).unwrap();
        assert_eq!(
            resolved,
            "<div>99% - SAVED</div><script>const obj = {{a: 1}};</script>"
        );

        let cap = CaptionBlock {
            words: std::sync::Arc::new(vec![
                CaptionWord {
                    text: "SHIP".into(),
                    start_sec: 0.0,
                    end_sec: 0.5,
                },
                CaptionWord {
                    text: "FAST".into(),
                    start_sec: 0.5,
                    end_sec: 1.0,
                },
            ]),
            preset: CaptionPreset::Karaoke,
            font_family: "Sora".into(),
            highlight_color: "#F7B733".into(),
        };
        let default_cap_clip = Clip {
            id: "t1".into(),
            label: "SHIP FAST".into(),
            start_sec: 0.0,
            duration_sec: 1.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Caption {
                caption: cap.clone(),
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        };
        let default_html = build_caption_overlay_html(&default_cap_clip, &cap, Some(1), 1080, 1920);
        assert!(default_html.contains("top:50.00%"));
        assert!(default_html.contains("#F7B733"));
        assert!(default_html.contains("FAST"));
        assert!(default_html.contains("window.__solarisSetCaptionWord"));

        let shifted_cap_clip = Clip {
            transform: Transform2D {
                y: 0.24,
                scale: f64::NAN,
                ..Transform2D::default()
            },
            ..default_cap_clip
        };
        let shifted_html = build_caption_overlay_html(&shifted_cap_clip, &cap, Some(1), 1080, 1920);
        assert!(shifted_html.contains("top:68.72%"));
        assert!(shifted_html.contains("scale(1.000)"));
    }

    #[test]
    fn caption_word_slicing_never_panics_on_near_end_words_or_missing_chromium() {
        let cap = CaptionBlock {
            words: std::sync::Arc::new(vec![
                CaptionWord {
                    text: "A".into(),
                    start_sec: 0.995,
                    end_sec: 1.0,
                },
                CaptionWord {
                    text: "B".into(),
                    start_sec: 0.999,
                    end_sec: 1.0,
                },
            ]),
            preset: CaptionPreset::Minimal,
            font_family: "Sora".into(),
            highlight_color: "#F7B733".into(),
        };
        let clip = Clip {
            id: "t_edge".into(),
            label: "Edge".into(),
            start_sec: 0.0,
            duration_sec: 1.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Caption {
                caption: cap.clone(),
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        };
        // Previously panicked when w_start + 0.02 > clip_end
        let slices = compute_caption_word_slices(&clip, &cap);
        assert!(!slices.is_empty());

        // Returning Err (never silent drop) when overlays exist and Chromium is unavailable
        let mut proj = Project::new_default("no_chrome", AspectPreset::Vertical9x16);
        let no_chrome = MediaToolchain {
            ffmpeg_path: None,
            ffprobe_path: None,
            chromium_path: None,
            whisper_cli_path: None,
        };
        let tokens = solaris_core_ir::BrandPlaybook::solaris_default().tokens;
        // No overlays -> Ok(empty)
        assert!(
            render_project_overlays_via_chromium_with_progress(
                &no_chrome,
                &proj,
                &tokens,
                &[],
                &[],
                Path::new("/tmp"),
                |_| {},
            )
            .unwrap()
            .is_empty()
        );
        // With an active overlay -> Err(ToolchainUnavailable)
        track_mut(&mut proj, "t1").clips.push(clip);
        assert!(matches!(
            render_project_overlays_via_chromium_with_progress(
                &no_chrome,
                &proj,
                &tokens,
                &[],
                &[],
                Path::new("/tmp"),
                |_| {},
            ),
            Err(MediaError::ToolchainUnavailable(_))
        ));
        assert!(matches!(
            render_batch_frame_overlays_via_chromium(
                &no_chrome,
                &proj,
                &[0.5],
                &tokens,
                &[],
                &[],
                Path::new("/tmp"),
            ),
            Err(MediaError::ToolchainUnavailable(_))
        ));
        assert_eq!(
            parse_devtools_port("DevTools listening on ws://127.0.0.1:43210/devtools/browser/abc"),
            Some(43210)
        );
    }

    #[test]
    fn gfx_design_viewport_matches_stage_coordinate_space() {
        assert_eq!(gfx_design_viewport(1080, 1920), (540, 960, 2.0));
        assert_eq!(gfx_design_viewport(1920, 1080), (960, 540, 2.0));
        assert_eq!(gfx_design_viewport(1080, 1080), (720, 720, 1.5));
        assert_eq!(gfx_design_viewport(320, 240), (320, 240, 1.0));
    }

    #[test]
    fn caption_css_sanitization_prevents_quote_attribute_breakout_and_allows_landscape_lower_third()
    {
        let cap = CaptionBlock {
            words: std::sync::Arc::new(vec![CaptionWord {
                text: "HELLO".into(),
                start_sec: 0.0,
                end_sec: 1.0,
            }]),
            preset: CaptionPreset::NeonGlow,
            font_family: "Sora'\" onclick=\"alert(1)".into(),
            highlight_color: "#F7B733\" onmouseover=\"alert(1)'".into(),
        };
        let clip = Clip {
            id: "t_inj".into(),
            label: "HELLO".into(),
            start_sec: 0.0,
            duration_sec: 1.0,
            source_in_sec: 0.0,
            transform: Transform2D {
                y: 0.42,
                ..Transform2D::default()
            },
            audio: AudioSettings::default(),
            payload: ClipKind::Caption {
                caption: cap.clone(),
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        };

        let landscape_html = build_caption_overlay_html(&clip, &cap, Some(0), 1920, 1080);
        // Quotes stripped so attributes & font-family cannot break out
        assert!(!landscape_html.contains("\" onmouseover="));
        assert!(!landscape_html.contains("onclick=\""));
        assert!(
            landscape_html
                .contains("font-family:'Sora onclick=alert(1)',var(--brand-font-display)")
        );
        assert!(landscape_html.contains("top:82.76%"));

        // Portrait remains safely clamped at y = 0.32 -> 74.96%
        let portrait_html = build_caption_overlay_html(&clip, &cap, Some(0), 1080, 1920);
        assert!(portrait_html.contains("top:74.96%"));
    }

    #[test]
    fn editorial_serif_caption_renders_pill_italic_active_and_instrument_serif_fallback() {
        let make_cap = |font_family: &str| CaptionBlock {
            words: std::sync::Arc::new(vec![
                CaptionWord {
                    text: "Slow".into(),
                    start_sec: 0.0,
                    end_sec: 0.4,
                },
                CaptionWord {
                    text: "craft".into(),
                    start_sec: 0.4,
                    end_sec: 0.8,
                },
                CaptionWord {
                    text: "wins".into(),
                    start_sec: 0.8,
                    end_sec: 1.2,
                },
            ]),
            preset: CaptionPreset::EditorialSerif,
            font_family: font_family.into(),
            highlight_color: "#F7B733".into(),
        };
        let make_clip = |caption: &CaptionBlock| Clip {
            id: "t_ed".into(),
            label: "Slow craft wins".into(),
            start_sec: 0.0,
            duration_sec: 1.2,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Caption {
                caption: caption.clone(),
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        };

        let sora_cap = make_cap("Sora");
        let sora_html =
            build_caption_overlay_html(&make_clip(&sora_cap), &sora_cap, Some(1), 1080, 1920);
        assert!(sora_html.contains("font-family:'Instrument Serif', Georgia, serif;"));
        assert!(sora_html.contains(
            "padding:8px 18px;border-radius:14px;background:rgba(16,15,14,0.84);border:1px solid rgba(244,241,234,0.16);box-shadow:0 8px 24px rgba(0,0,0,0.45);font-weight:400;letter-spacing:-0.015em;line-height:1.15;"
        ));
        assert!(sora_html.contains("text-transform:none;"));
        assert!(!sora_html.contains("text-transform:uppercase"));
        assert!(!sora_html.contains("background:#F7B733"));
        assert!(sora_html.contains(
            "data-word-idx=\"0\" style=\"display:inline-block;color:#F4F1EA;opacity:0.96;\""
        ));
        assert!(sora_html.contains(
            "data-word-idx=\"1\" style=\"display:inline-block;color:#F7B733;font-style:italic;\""
        ));
        assert!(sora_html.contains(
            "data-word-idx=\"2\" style=\"display:inline-block;color:rgba(244,241,234,0.72);\""
        ));

        let empty_cap = make_cap("");
        let empty_html =
            build_caption_overlay_html(&make_clip(&empty_cap), &empty_cap, Some(0), 1080, 1920);
        assert!(empty_html.contains("font-family:'Instrument Serif', Georgia, serif;"));

        let lowercase_sora_cap = make_cap("sora");
        let lowercase_sora_html = build_caption_overlay_html(
            &make_clip(&lowercase_sora_cap),
            &lowercase_sora_cap,
            Some(0),
            1080,
            1920,
        );
        assert!(lowercase_sora_html.contains("font-family:'Instrument Serif', Georgia, serif;"));

        let custom_cap = make_cap("Playfair Display");
        let custom_html =
            build_caption_overlay_html(&make_clip(&custom_cap), &custom_cap, Some(0), 1080, 1920);
        assert!(
            custom_html
                .contains("font-family:'Playfair Display', 'Instrument Serif', Georgia, serif;")
        );

        let mut minimal_cap = make_cap("Sora");
        minimal_cap.preset = CaptionPreset::Minimal;
        let minimal_html =
            build_caption_overlay_html(&make_clip(&minimal_cap), &minimal_cap, Some(0), 1080, 1920);
        assert!(minimal_html.contains("gap:0.26em;"));
        assert!(minimal_html.contains("line-height:1.18;"));

        let mut karaoke_cap = make_cap("Sora");
        karaoke_cap.preset = CaptionPreset::Karaoke;
        let karaoke_html =
            build_caption_overlay_html(&make_clip(&karaoke_cap), &karaoke_cap, Some(0), 1080, 1920);
        assert!(karaoke_html.contains("gap:0.26em;"));
        assert!(karaoke_html.contains("line-height:1.18;"));
    }

    #[test]
    fn cdp_http_reader_respects_content_length_without_waiting_for_keepalive_eof() {
        struct KeepAliveReader {
            data: Vec<u8>,
            pos: usize,
        }
        impl Read for KeepAliveReader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.pos >= self.data.len() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "simulated keep-alive stall (EOF never arrives)",
                    ));
                }
                let n = buf.len().min(self.data.len() - self.pos);
                buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
                self.pos += n;
                Ok(n)
            }
        }

        let json_body =
            r#"[{"type":"page","webSocketDebuggerUrl":"ws://127.0.0.1:9222/devtools/page/1"}]"#;
        let raw_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            json_body.len(),
            json_body
        );
        let mut reader = KeepAliveReader {
            data: raw_resp.into_bytes(),
            pos: 0,
        };
        let (status, body) = read_http_response_body(&mut reader).unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, json_body.as_bytes());

        // Also verify Transfer-Encoding: chunked without EOF
        let chunked = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
            json_body.len(),
            json_body
        );
        let mut chunked_reader = KeepAliveReader {
            data: chunked.into_bytes(),
            pos: 0,
        };
        let (c_status, c_body) = read_http_response_body(&mut chunked_reader).unwrap();
        assert_eq!(c_status, 200);
        assert_eq!(c_body, json_body.as_bytes());
    }

    #[test]
    fn persistent_cdp_session_launches_and_renders_animated_frames_when_chrome_available() {
        let toolchain = MediaToolchain::from_env();
        let Some(chrome) = toolchain.chromium_path.as_ref() else {
            return;
        };

        let dir = std::env::temp_dir().join(format!("solaris_cdp_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let _guard = TempDirGuard(dir.clone());

        let mut session = ChromiumCdpSession::launch(chrome, 320, 480, &dir)
            .expect("persistent CDP Chromium session must connect cleanly on keep-alive HTTP");
        let tokens = solaris_core_ir::BrandPlaybook::solaris_default().tokens;
        let doc = build_overlay_html(
            r#"<div class="clip" data-start="0" data-duration="2"><h1 id="t">SOLARIS</h1><script>window.__timelines={};const tl=gsap.timeline({paused:true});tl.fromTo('#t',{opacity:0},{opacity:1,duration:1},0);window.__timelines.main=tl;</script></div>"#,
            &tokens,
            &[],
            2.0,
            0.0,
        );
        session.load_html(&doc).unwrap();
        session
            .evaluate_js("window.__solarisSeek(1.0); void document.body.offsetHeight;")
            .unwrap();
        let png_path = dir.join("out.png");
        session.capture_png(&png_path).unwrap();
        let meta = fs::metadata(&png_path).unwrap();
        assert!(meta.len() > 200, "expected non-empty PNG from CDP");
    }

    #[test]
    fn cli_screenshot_fallback_fails_closed_for_large_html_without_file_uri() {
        let dir = std::env::temp_dir().join(format!("solaris_cli_limit_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let _guard = TempDirGuard(dir.clone());

        let huge_html = format!("<div>{}</div>", "A".repeat(MAX_CLI_DATA_URI_BYTES + 1024));
        let png_path = dir.join("out.png");
        let err = run_chromium_screenshot(
            Path::new("/nonexistent/chrome"),
            &huge_html,
            &png_path,
            320,
            480,
            1.0,
            &dir,
        )
        .expect_err("oversized CLI screenshot HTML must fail closed");
        let msg = format!("{err}");
        assert!(
            msg.contains("refusing file:// fallback"),
            "expected fail-closed message, got: {msg}"
        );
    }

    #[test]
    fn cdp_session_loads_opaque_origin_blocks_file_navigation_and_handles_large_html() {
        let toolchain = MediaToolchain::from_env();
        let Some(chrome) = toolchain.chromium_path.as_ref() else {
            return;
        };

        let dir = std::env::temp_dir().join(format!("solaris_cdp_sec_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let _guard = TempDirGuard(dir.clone());

        // Create a local secret file on disk that an untrusted overlay will attempt to read via file:// navigation.
        let secret_file = dir.join("host_secret.txt");
        let secret_marker = "SOLARIS_LOCAL_HOST_SECRET_DO_NOT_DISCLOSE_98765";
        fs::write(&secret_file, secret_marker).unwrap();
        let secret_uri = test_file_uri(&secret_file);

        let mut session = ChromiumCdpSession::launch(chrome, 320, 240, &dir)
            .expect("persistent CDP Chromium session must launch");

        // 1. Direct navigation to file:// via navigate_url_and_wait must be rejected immediately.
        let direct_err = session
            .navigate_url_and_wait(&secret_uri)
            .expect_err("direct CDP navigation to file:// must be blocked");
        assert!(
            format!("{direct_err}").contains("blocked forbidden CDP navigation URL"),
            "unexpected error: {direct_err}"
        );

        // 2. Load an untrusted overlay attempting runtime file:// navigation & subresource access.
        let tokens = solaris_core_ir::BrandPlaybook::solaris_default().tokens;
        let evil_body = format!(
            r#"<div class="clip" data-start="0" data-duration="2" style="width:100%;height:100%;background:#112233;color:#F7F5EF;">SAFE_OVERLAY_MARKER</div>
<script>
try {{ location.href = "{secret_uri}"; }} catch (_) {{}}
try {{ window["location"] = "{secret_uri}"; }} catch (_) {{}}
</script>"#
        );
        let evil_doc = build_overlay_html(&evil_body, &tokens, &[], 2.0, 0.0);
        session
            .load_html(&evil_doc)
            .expect("opaque-origin load_html should succeed while blocking file:// navigation");

        // Verify origin is opaque ("null") and URL remained about:blank, with no secret text in DOM.
        let origin_res = session.evaluate_js("window.origin").unwrap();
        assert_eq!(
            origin_res
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(|v| v.as_str()),
            Some("null"),
            "overlay must execute in opaque origin"
        );
        let href_res = session.evaluate_js("window.location.href").unwrap();
        assert_eq!(
            href_res
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(|v| v.as_str()),
            Some("about:blank"),
            "frame URL must remain about:blank"
        );
        let text_res = session
            .evaluate_js("document.body ? document.body.innerText : ''")
            .unwrap();
        let body_text = text_res
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        assert!(
            !body_text.contains(secret_marker),
            "local file content leaked into DOM: {body_text}"
        );
        assert!(
            body_text.contains("SAFE_OVERLAY_MARKER"),
            "expected overlay DOM to remain intact, got: {body_text}"
        );

        // Capture PNG and verify it is a valid non-empty PNG representing the overlay (not a white file:// text page).
        let png_bytes = session
            .capture_png_bytes()
            .expect("screenshot capture must succeed on opaque-origin frame");
        assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(png_bytes.len() > 200);
        // Decode bottom-right background pixel (300, 220) to verify the dark #112233 overlay rendered instead of a white file:// text view.
        let (w, h, rgba) = decode_png_rgba(&png_bytes).expect("captured PNG must decode as RGBA");
        let idx = (((h - 20) * w + (w - 20)) * 4) as usize;
        let px = &rgba[idx..idx + 4];
        assert!(
            px[0] < 40 && px[1] < 50 && px[2] < 70 && px[3] > 200,
            "expected dark #112233 overlay pixel, got {:?}",
            px
        );

        // 3. Verify large HTML (> 1.6 MB) loads cleanly via Page.setDocumentContent without file:// fallback.
        let large_padding = "X".repeat(1_600_000);
        let large_body = format!(
            r#"<div class="clip" data-start="0" data-duration="1" data-pad="{large_padding}">LARGE_OK</div>"#
        );
        let large_doc = build_overlay_html(&large_body, &tokens, &[], 1.0, 0.0);
        assert!(large_doc.len() > 1_600_000);
        session
            .navigate_html_in_memory(&large_doc)
            .expect("large HTML (>1.6MB) must load in memory without file:// fallback");
        let large_text = session
            .evaluate_js("document.body ? document.body.innerText : ''")
            .unwrap();
        assert_eq!(
            large_text
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(|v| v.as_str()),
            Some("LARGE_OK")
        );
    }

    #[test]
    fn resolve_overlay_worker_count_bounds_parallelism_cleanly() {
        assert_eq!(resolve_overlay_worker_count(1, 100, None), 1);
        assert_eq!(resolve_overlay_worker_count(6, 4, None), 1);
        assert_eq!(resolve_overlay_worker_count(6, 180, Some(3)), 3);
        assert_eq!(resolve_overlay_worker_count(2, 180, Some(6)), 2);
        assert_eq!(resolve_overlay_worker_count(12, 900, Some(99)), 8);
        assert_eq!(resolve_overlay_worker_count(6, 180, Some(1)), 1);
    }

    #[test]
    fn wcag_contrast_and_no_chrome_audit_degradation() {
        let low = wcag_contrast_ratio([40, 28, 28], [26, 14, 14]);
        assert!(low < 2.0);
        let suggested = suggest_compliant_foreground_color([40, 28, 28], [26, 14, 14], 4.5);
        let sug_rgb = parse_hex_rgb_or_default(&suggested, [0, 0, 0]);
        assert!(wcag_contrast_ratio(sug_rgb, [26, 14, 14]) >= 4.5);

        let no_chrome = MediaToolchain {
            ffmpeg_path: None,
            ffprobe_path: None,
            chromium_path: None,
            whisper_cli_path: None,
        };
        let mut proj = Project::new_default("audit_no_chrome", AspectPreset::Vertical9x16);
        let tokens = solaris_core_ir::BrandPlaybook::solaris_default().tokens;
        assert!(
            audit_project_gfx_via_chromium(&no_chrome, &proj, &tokens, &[], &[], None)
                .unwrap()
                .is_empty()
        );
        track_mut(&mut proj, "g1").clips.push(Clip {
            id: "g1-nc".into(),
            label: "NC".into(),
            start_sec: 0.0,
            duration_sec: 3.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: None,
                    props: serde_json::json!({}),
                    inline_html: Some("<div class=\"clip\">Hi</div>".to_string().into()),
                    motion_assertions: Vec::new(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });
        assert!(matches!(
            audit_project_gfx_via_chromium(&no_chrome, &proj, &tokens, &[], &[], None),
            Err(MediaError::ToolchainUnavailable(_))
        ));
    }

    #[test]
    fn cdp_dom_and_contrast_audit_detects_real_defects_and_passes_clean_scene_when_chrome_available()
     {
        let toolchain = MediaToolchain::from_env();
        if toolchain.chromium_path.is_none() {
            return;
        }
        let tokens = solaris_core_ir::BrandPlaybook::solaris_default().tokens;

        let make_clip = |id: &str, dur: f64, html: &str| Clip {
            id: id.into(),
            label: id.into(),
            start_sec: 0.0,
            duration_sec: dur,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: None,
                    props: serde_json::json!({}),
                    inline_html: Some(html.to_string().into()),
                    motion_assertions: Vec::new(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        };

        // 1. Defect suite: clipped_text, dom_overlap, text_below_floor, first_frame_empty,
        //    caption_zone_collision, contrast_aa_failure, sweep_static, line_unread
        let mut proj = Project::new_default("cdp_defects", AspectPreset::Vertical9x16);
        // Active T1 caption at y=0.24 -> ~68.7vh band
        track_mut(&mut proj, "t1").clips.push(Clip {
            id: "t1-cap".into(),
            label: "CAP".into(),
            start_sec: 0.0,
            duration_sec: 5.0,
            source_in_sec: 0.0,
            transform: Transform2D {
                y: 0.24,
                ..Transform2D::default()
            },
            audio: AudioSettings::default(),
            payload: ClipKind::Caption {
                caption: CaptionBlock {
                    words: std::sync::Arc::new(vec![]),
                    preset: CaptionPreset::Minimal,
                    font_family: "Sora".into(),
                    highlight_color: "#F7B733".into(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });

        let defect_html = r#"
        <div class="clip" data-start="0" data-duration="5" style="position:fixed;inset:0;width:100vw;height:100vh;opacity:0;">
          <div id="tiny" style="position:absolute;top:10vh;left:8vw;font-size:9px;color:#F7F5EF;">Micro copy</div>
          <div id="clipped" style="position:absolute;top:20vh;left:8vw;width:80px;height:22px;overflow:hidden;white-space:nowrap;font-size:20px;color:#F7F5EF;">Super Long Overflowing Headline Text</div>
          <div id="ovA" style="position:absolute;top:32vh;left:8vw;font-size:24px;color:#F7F5EF;">Layer Alpha</div>
          <div id="ovB" style="position:absolute;top:32.2vh;left:8.5vw;font-size:24px;color:#F7F5EF;">Layer Beta</div>
          <div id="low-contrast-card" style="position:absolute;top:44vh;left:8vw;padding:16px;background:linear-gradient(135deg,#1A0E0E,#241414);">
            <p id="bad-contrast" style="font-size:18px;color:#2E1C1C;">Unreadable dark text on dark gradient</p>
          </div>
          <div id="cap-collide" style="position:absolute;top:68vh;left:10vw;font-size:22px;color:#F7F5EF;">Collides with T1</div>
        </div>
        <script>
          window.__timelines = {};
          const tl = gsap.timeline({paused: true});
          tl.to(".clip", { opacity: 1, duration: 0.4 }, 0.3);
          window.__timelines.main = tl;
        </script>"#;
        track_mut(&mut proj, "g1")
            .clips
            .push(make_clip("g-defects", 5.0, defect_html));

        // Second clip: unregistered timeline -> sweep_static + dead_stretch + off_pivot_rotation/drift
        let static_html = r#"
        <div class="clip" data-start="0" data-duration="4.5" style="position:fixed;inset:0;width:100vw;height:100vh;">
          <h1 id="frozen" style="position:absolute;top:14vh;left:8vw;font-size:24px;color:#F7F5EF;">Static Scene</h1>
        </div>
        <script>
          // Intentionally never registers timeline so __solarisSeek sees no movement
          const unused = gsap.timeline({paused: false});
        </script>"#;
        track_mut(&mut proj, "g1")
            .clips
            .push(make_clip("g-static", 4.5, static_html));

        let audits = audit_project_gfx_via_chromium(&toolchain, &proj, &tokens, &[], &[], None)
            .expect("CDP audit must succeed");
        assert_eq!(audits.len(), 2);

        let f1 = &audits[0].report.findings;
        let codes1: HashSet<&str> = f1.iter().map(|f| f.code.as_str()).collect();
        assert!(codes1.contains("first_frame_empty"), "codes={codes1:?}");
        assert!(codes1.contains("text_below_floor"), "codes={codes1:?}");
        assert!(codes1.contains("clipped_text"), "codes={codes1:?}");
        assert!(codes1.contains("dom_overlap"), "codes={codes1:?}");
        assert!(
            codes1.contains("caption_zone_collision"),
            "codes={codes1:?}"
        );
        assert!(codes1.contains("contrast_aa_failure"), "codes={codes1:?}");
        let contrast_f = f1.iter().find(|f| f.code == "contrast_aa_failure").unwrap();
        assert!(contrast_f.measured_ratio.unwrap_or(99.0) < 4.5);
        assert!(contrast_f.suggested_color.is_some());

        let f2 = &audits[1].report.findings;
        let codes2: HashSet<&str> = f2.iter().map(|f| f.code.as_str()).collect();
        assert!(codes2.contains("sweep_static"), "codes={codes2:?}");
        assert!(codes2.contains("dead_stretch"), "codes={codes2:?}");

        // 2. Clean well-contrasted continuously animated scene -> zero Issues
        let mut clean_proj = Project::new_default("cdp_clean", AspectPreset::Vertical9x16);
        let clean_html = r#"
        <div class="clip" data-start="0" data-duration="4" style="position:fixed;inset:0;width:100vw;height:100vh;padding:8vh 7vw;display:flex;flex-direction:column;gap:2vh;background:#080404;">
          <div id="pill" style="display:inline-block;padding:8px 16px;background:#1A0E0E;border-radius:12px;font-size:16px;color:#F7B733;">FEATURED</div>
          <h1 id="headline" style="font-size:32px;line-height:1.15;color:#F7F5EF;">CLEAN MOTION TITLE</h1>
          <p id="sub" style="font-size:18px;line-height:1.35;color:#F7F5EF;">Readable copy inside the safe band.</p>
        </div>
        <script>
          window.__timelines = {};
          const tl = gsap.timeline({paused: true});
          tl.fromTo('#headline', { y: 14 }, { y: -6, duration: 3.8, ease: 'none' }, 0);
          window.__timelines.main = tl;
        </script>"#;
        track_mut(&mut clean_proj, "g1")
            .clips
            .push(make_clip("g-clean", 4.0, clean_html));
        let clean_audits =
            audit_project_gfx_via_chromium(&toolchain, &clean_proj, &tokens, &[], &[], None)
                .unwrap();
        assert_eq!(clean_audits.len(), 1);
        assert!(clean_audits[0].report.first_frame_ink_ratio > 0.02);
        let hard_issues: Vec<_> = clean_audits[0]
            .report
            .findings
            .iter()
            .filter(|f| f.severity == QaSeverity::Issue)
            .collect();
        assert!(
            hard_issues.is_empty(),
            "unexpected hard issues: {hard_issues:?}"
        );
    }

    #[test]
    fn cdp_audit_detects_rotation_drift_off_pivot_and_line_unread_and_video_backdrop_contrast() {
        let toolchain = MediaToolchain::from_env();
        if toolchain.chromium_path.is_none() {
            return;
        }
        let tokens = solaris_core_ir::BrandPlaybook::solaris_default().tokens;
        let mut proj = Project::new_default("cdp_motion_craft", AspectPreset::Vertical9x16);
        let html = r##"
        <div class="clip" data-start="0" data-duration="4" style="position:fixed;inset:0;width:100vw;height:100vh;padding:8vh 7vw;">
          <div id="rotor" style="position:absolute;top:16vh;left:25vw;width:120px;height:120px;background:#F05A00;transform-origin:0 0;">ROTATE</div>
          <svg viewBox="0 0 200 200" style="position:absolute;top:40vh;left:20vw;width:180px;height:180px;">
            <circle cx="100" cy="100" r="8" fill="#F7B733"/>
            <rect id="needle" x="100" y="96" width="70" height="8" fill="#F7F5EF"/>
          </svg>
          <p id="flash-line" style="position:absolute;top:72vh;left:10vw;font-size:18px;color:#F7F5EF;opacity:0;">Ten long words flashing very briefly on screen before vanishing</p>
        </div>
        <script>
          window.__timelines = {};
          const tl = gsap.timeline({paused: true});
          tl.to('#rotor', { rotation: 90, duration: 3.5, ease: 'none' }, 0);
          tl.to('#needle', { rotation: 180, transformOrigin: '50% 50%', duration: 3.5, ease: 'none' }, 0);
          tl.to('#flash-line', { opacity: 1, duration: 0.1 }, 1.0);
          tl.to('#flash-line', { opacity: 0, duration: 0.1 }, 1.3);
          window.__timelines.main = tl;
        </script>"##;
        track_mut(&mut proj, "g1").clips.push(Clip {
            id: "g-motion".into(),
            label: "Motion".into(),
            start_sec: 0.0,
            duration_sec: 4.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: None,
                    props: serde_json::json!({}),
                    inline_html: Some(html.to_string().into()),
                    motion_assertions: Vec::new(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });

        let audits = audit_project_gfx_via_chromium(&toolchain, &proj, &tokens, &[], &[], None)
            .expect("CDP motion/craft audit must succeed");
        let codes: HashSet<&str> = audits[0]
            .report
            .findings
            .iter()
            .map(|f| f.code.as_str())
            .collect();
        assert!(codes.contains("rotation_pivot_drift"), "codes={codes:?}");
        assert!(codes.contains("off_pivot_rotation"), "codes={codes:?}");
        assert!(codes.contains("line_unread"), "codes={codes:?}");

        // Video backdrop contrast: bare transparent text over video is skipped, opaque card is checked against black/white
        let cand_bare = JsContrastCandidate {
            selector: "#bare".into(),
            text: "Bare".into(),
            fg_rgba: [247, 245, 239, 255],
            stroke_rgba: None,
            font_px: 20.0,
            font_weight: 600,
            bbox: JsRect {
                x: 10.0,
                y: 10.0,
                w: 40.0,
                h: 20.0,
            },
            css_bg_rgb: None,
        };
        let transparent_png = (200u32, 200u32, vec![0u8; 200 * 200 * 4]);
        let bare_res = evaluate_wcag_for_sample(
            &[cand_bare],
            Some(&transparent_png),
            &WcagEvalContext {
                css_w: 200.0,
                css_h: 200.0,
                brand_bg_rgb: [8, 4, 4],
                has_video_backdrop: true,
                timestamp_sec: 1.0,
            },
        );
        assert!(
            bare_res.is_empty(),
            "bare text over unknown video must not false-fail"
        );

        // Mid-gray opaque card over video fails contrast against black/white worst case
        let mut gray_card = vec![0u8; 200 * 200 * 4];
        for px in gray_card.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[130, 130, 130, 240]);
        }
        let cand_card = JsContrastCandidate {
            selector: "#card-txt".into(),
            text: "Low".into(),
            fg_rgba: [150, 150, 150, 255],
            stroke_rgba: None,
            font_px: 16.0,
            font_weight: 400,
            bbox: JsRect {
                x: 10.0,
                y: 10.0,
                w: 60.0,
                h: 30.0,
            },
            css_bg_rgb: None,
        };
        let card_res = evaluate_wcag_for_sample(
            &[cand_card],
            Some(&(200, 200, gray_card)),
            &WcagEvalContext {
                css_w: 200.0,
                css_h: 200.0,
                brand_bg_rgb: [8, 4, 4],
                has_video_backdrop: true,
                timestamp_sec: 1.0,
            },
        );
        assert_eq!(card_res.len(), 1);
        assert_eq!(card_res[0].code, "contrast_aa_failure");
    }

    #[test]
    fn wcag_enforces_4_5_for_normal_css_text_at_dpr_2() {
        // #6C6C6C on #000000 has ~3.94:1 contrast: fails 4.5:1 (normal 16px) but passes 3.0:1 (large 28px)
        let normal_cand = JsContrastCandidate {
            selector: "#normal-body".into(),
            text: "Body text".into(),
            fg_rgba: [108, 108, 108, 255],
            stroke_rgba: None,
            font_px: 16.0,
            font_weight: 400,
            bbox: JsRect {
                x: 10.0,
                y: 10.0,
                w: 100.0,
                h: 24.0,
            },
            css_bg_rgb: Some([0, 0, 0]),
        };
        let large_cand = JsContrastCandidate {
            selector: "#large-head".into(),
            text: "Heading".into(),
            fg_rgba: [108, 108, 108, 255],
            stroke_rgba: None,
            font_px: 28.0,
            font_weight: 400,
            bbox: JsRect {
                x: 10.0,
                y: 50.0,
                w: 160.0,
                h: 36.0,
            },
            css_bg_rgb: Some([0, 0, 0]),
        };
        let res = evaluate_wcag_for_sample(
            &[normal_cand, large_cand],
            None,
            &WcagEvalContext {
                css_w: 540.0,
                css_h: 960.0,
                brand_bg_rgb: [0, 0, 0],
                has_video_backdrop: false,
                timestamp_sec: 1.0,
            },
        );
        assert_eq!(
            res.len(),
            1,
            "only normal 16px text should fail 4.5:1: {res:?}"
        );
        assert_eq!(res[0].selector, "#normal-body");
        assert_eq!(res[0].code, "contrast_aa_failure");
    }

    #[test]
    fn static_hold_dedup_reuses_identical_static_frames() {
        let dir = std::env::temp_dir().join(format!("solaris_dedup_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let f1 = dir.join("frame_000001.png");
        let f2 = dir.join("frame_000002.png");
        let f3 = dir.join("frame_000003.png");
        fs::write(&f1, b"png-frame-1").unwrap();

        let mut tracker = StaticHoldTracker::default();
        assert!(!tracker.try_reuse_previous(&f1, false, "sigA").unwrap());
        tracker.record_captured(f1.clone(), false, "sigA".to_string());

        // Identical static signature -> reused
        assert!(tracker.try_reuse_previous(&f2, false, "sigA").unwrap());
        assert_eq!(fs::read(&f2).unwrap(), b"png-frame-1");
        assert_eq!(tracker.reused_count, 1);

        // Changed signature or active animation -> not reused
        assert!(!tracker.try_reuse_previous(&f3, true, "sigA").unwrap());
        assert!(!tracker.try_reuse_previous(&f3, false, "sigB").unwrap());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn js_audit_sample_deserializes_without_removed_dead_fields() {
        let json_payload = serde_json::json!({
            "inner_w": 1080.0,
            "inner_h": 1920.0,
            "painted": true,
            "ink_ratio": 0.25,
            "quantized_sig": "1|matrix(1,0,0,1,0,0)",
            "raw_sig": "1|matrix(1,0,0,1,0,0)",
            "anim_pending": false,
            "instant_findings": [],
            "readable_blocks": [],
            "rotating_boxes": [{
                "selector": "#card",
                "cx": 540.0,
                "cy": 960.0,
                "angle_deg": 12.5,
                "long_side": 320.0
            }],
            "svg_pointers": [],
            "svg_hubs": [],
            "contrast_candidates": []
        });
        let sample: JsAuditSample =
            serde_json::from_value(json_payload).expect("JsAuditSample should deserialize");
        assert_eq!(sample.inner_w, 1080.0);
        assert_eq!(sample.inner_h, 1920.0);
        assert!(sample.painted);
        assert_eq!(sample.rotating_boxes.len(), 1);
        assert_eq!(sample.rotating_boxes[0].selector, "#card");
        assert!((sample.rotating_boxes[0].angle_deg - 12.5).abs() < 1e-9);
    }

    #[test]
    fn parse_static_hold_eval_unwraps_cdp_result_value() {
        let cdp_envelope = serde_json::json!({
            "result": {
                "type": "object",
                "value": {
                    "anim_pending": false,
                    "sig": "1|matrix(1,0,0,1,0,0)|5"
                }
            }
        });
        assert_eq!(
            parse_static_hold_eval(&cdp_envelope),
            (false, "1|matrix(1,0,0,1,0,0)|5")
        );

        let malformed = serde_json::json!({});
        assert_eq!(parse_static_hold_eval(&malformed), (true, ""));
    }

    #[test]
    fn build_static_hold_probe_js_checks_children_not_global_is_active() {
        let js = build_static_hold_probe_js(1.25);
        assert!(js.contains("window.__solarisSeek(1.250000)"));
        assert!(
            !js.contains("globalTimeline.isActive"),
            "must not use GSAP 3 globalTimeline.isActive() which stays true when paused"
        );
        assert!(js.contains("getChildren(true, true, false)"));
        assert!(js.contains("window.__timelines"));
        assert!(js.contains("window.__solarisOnSeek"));
        assert!(js.contains("getComputedTiming"));
    }

    #[test]
    fn static_hold_tracker_deduplicates_held_frames_in_live_chromium_cdp() {
        let tc = MediaToolchain::from_env();
        if tc.chromium_path.is_none() {
            return;
        }
        let mut p = Project::new_default(
            "StaticHoldCdp",
            solaris_core_ir::AspectPreset::Landscape16x9,
        );
        p.canvas.width = 320;
        p.canvas.height = 180;
        p.canvas.fps_num = 30;
        p.canvas.fps_den = 1;

        let gfx_track = std::sync::Arc::make_mut(
            p.tracks
                .iter_mut()
                .find(|t| t.kind == TrackKind::Gfx)
                .unwrap(),
        );
        gfx_track.clips.push(Clip {
            id: "gfx_hold".into(),
            label: "HoldTest".into(),
            start_sec: 0.0,
            duration_sec: 2.0,
            source_in_sec: 0.0,
            transform: solaris_core_ir::Transform2D::default(),
            audio: solaris_core_ir::AudioSettings::default(),
            payload: ClipKind::Gfx {
                gfx: solaris_core_ir::GfxInstance {
                    asset_id: None,
                    inline_html: Some(
                        std::sync::Arc::new(r##"<div id="badge" style="width:120px;height:40px;background:#f7b733;opacity:0;transform:translateY(24px);">HOLD</div>
<script>
const tl = gsap.timeline();
tl.to("#badge", { opacity: 1, y: 0, duration: 0.5, ease: "power2.out" });
</script>"##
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

        let tmp = std::env::temp_dir().join(format!("solaris_cdp_hold_{}", Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let _guard = TempDirGuard(tmp.clone());

        let tokens = BrandTokens {
            bg: "#080404".into(),
            surface: "#1A0E0E".into(),
            ink: "#F7F5EF".into(),
            accent: "#F05A00".into(),
            accent_secondary: "#F7B733".into(),
            font_display: "Sora".into(),
            font_body: "Sora".into(),
        };
        let specs = render_project_overlays_via_chromium_with_progress(
            &tc,
            &p,
            &tokens,
            &[],
            &[],
            &tmp,
            |_| {},
        )
        .expect("live CDP overlay render should succeed");
        assert_eq!(specs.len(), 1);
        assert!(specs[0].is_sequence);

        let seq_dir = specs[0].path.parent().unwrap();
        let mut pngs: Vec<PathBuf> = fs::read_dir(seq_dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("png"))
            .collect();
        pngs.sort();
        assert!(
            pngs.len() >= 30,
            "expected >= 30 rendered frames, got {}",
            pngs.len()
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let mut inos = HashSet::new();
            let mut max_nlink = 0u64;
            for png in &pngs {
                let meta = fs::metadata(png).unwrap();
                inos.insert(meta.ino());
                max_nlink = max_nlink.max(meta.nlink());
            }
            assert!(
                inos.len() < pngs.len(),
                "expected StaticHoldTracker to reuse held frames (unique_inos={}, total_frames={})",
                inos.len(),
                pngs.len()
            );
            assert!(
                max_nlink > 1,
                "expected hardlinked static hold frames (max_nlink={max_nlink})"
            );
            // Animated segment (frame 1 at t=0.0 vs mid-flight frame 8 at t~0.24s) must remain distinct
            let first_ino = fs::metadata(&pngs[0]).unwrap().ino();
            let mid_ino = fs::metadata(&pngs[7]).unwrap().ino();
            assert_ne!(
                first_ino, mid_ino,
                "animated frames during 0..0.5s must not be collapsed into a single hold frame"
            );
        }
    }

    #[test]
    fn aggregate_collapses_same_edge_safe_zone_and_skips_transient_dom_overlap() {
        let mk_sample = |sig: &str, instant: Vec<JsInstantFinding>| JsAuditSample {
            inner_w: 540.0,
            inner_h: 960.0,
            painted: true,
            ink_ratio: 0.25,
            quantized_sig: sig.to_string(),
            raw_sig: sig.to_string(),
            anim_pending: true,
            instant_findings: instant,
            readable_blocks: vec![],
            rotating_boxes: vec![],
            svg_pointers: vec![],
            svg_hubs: vec![],
            contrast_candidates: vec![],
        };

        let samples = vec![
            (
                0.0,
                mk_sample(
                    "a",
                    vec![
                        JsInstantFinding {
                            code: "dom_overlap".into(),
                            severity: "issue".into(),
                            selector: "#eyebrow || #title".into(),
                            message: "Transient entrance overlap".into(),
                            fix_hint: "Adjust spacing".into(),
                        },
                        JsInstantFinding {
                            code: "outside_safe_zone".into(),
                            severity: "warning".into(),
                            selector: "footer > span:nth-of-type(1)".into(),
                            message: "Foreground element footer > span:nth-of-type(1) crosses safe margin (bottom edge).".into(),
                            fix_hint: "Move inside 6vh..88vh.".into(),
                        },
                        JsInstantFinding {
                            code: "outside_safe_zone".into(),
                            severity: "warning".into(),
                            selector: "footer > span:nth-of-type(2)".into(),
                            message: "Foreground element footer > span:nth-of-type(2) crosses safe margin (bottom edge).".into(),
                            fix_hint: "Move inside 6vh..88vh.".into(),
                        },
                    ],
                ),
            ),
            (
                1.5,
                mk_sample(
                    "b",
                    vec![JsInstantFinding {
                        code: "outside_safe_zone".into(),
                        severity: "warning".into(),
                        selector: "footer > span:nth-of-type(3)".into(),
                        message: "Foreground element footer > span:nth-of-type(3) crosses safe margin (bottom edge).".into(),
                        fix_hint: "Move inside 6vh..88vh.".into(),
                    }],
                ),
            ),
        ];

        let report =
            aggregate_clip_samples(4.0, true, true, false, vec![0.0, 1.5], &samples, vec![]);
        assert!(
            !report.findings.iter().any(|f| f.code == "dom_overlap"),
            "single-sample transient dom_overlap on dynamic clip should be skipped: {:?}",
            report.findings
        );
        let safe_zone: Vec<_> = report
            .findings
            .iter()
            .filter(|f| f.code == "outside_safe_zone")
            .collect();
        assert_eq!(
            safe_zone.len(),
            1,
            "sibling safe-zone warnings on same edge must collapse"
        );
        assert!(
            safe_zone[0].message.contains("(+2 more)"),
            "expected collapsed count in message, got: {}",
            safe_zone[0].message
        );
    }

    #[test]
    fn walkers_translation_and_scattered_heads_do_not_trigger_rotation_false_positives() {
        // 5 samples of a marching character group (#walkers > g) swaying ±14° while walking linearly
        // across X, plus 2 scattered walker head <circle>s in the same SVG and swinging legs.
        let sample_points: [(f64, f64, f64, f64); 5] = [
            (0.0, 100.0, -14.0, 20.0),
            (1.0, 170.0, 14.0, -12.0),
            (2.0, 240.0, -14.0, 20.0),
            (3.0, 310.0, 14.0, -12.0),
            (4.0, 380.0, -14.0, 20.0),
        ];
        let samples: Vec<(f64, JsAuditSample)> = sample_points
            .into_iter()
            .enumerate()
            .map(|(i, (t, cx, walker_angle, leg_angle))| {
                let rad = leg_angle.to_radians();
                let lx = cx + 40.0 * rad.sin();
                let ly = 540.0 + 40.0 * rad.cos();
                (
                    t,
                    JsAuditSample {
                        inner_w: 540.0,
                        inner_h: 960.0,
                        painted: true,
                        ink_ratio: 0.25,
                        quantized_sig: format!("sig-{i}"),
                        raw_sig: format!("raw-{i}"),
                        anim_pending: true,
                        instant_findings: vec![],
                        readable_blocks: vec![],
                        rotating_boxes: vec![JsRotatingBox {
                            selector: "#walkers > g:nth-of-type(1)".into(),
                            cx,
                            cy: 500.0,
                            angle_deg: walker_angle,
                            long_side: 120.0,
                        }],
                        svg_pointers: vec![JsSvgPointer {
                            svg_key: "#walkers".into(),
                            selector: "#walkers > g:nth-of-type(1) > path:nth-of-type(3)".into(),
                            ax: cx,
                            ay: 500.0,
                            bx: lx,
                            by: ly,
                            angle_deg: leg_angle,
                            len: 40.0,
                        }],
                        svg_hubs: vec![
                            JsSvgHub {
                                svg_key: "#walkers".into(),
                                hx: 120.0,
                                hy: 440.0,
                            },
                            JsSvgHub {
                                svg_key: "#walkers".into(),
                                hx: 420.0,
                                hy: 440.0,
                            },
                        ],
                        contrast_candidates: vec![],
                    },
                )
            })
            .collect();

        let report = aggregate_clip_samples(
            4.5,
            true,
            true,
            false,
            sample_points.iter().map(|s| s.0).collect(),
            &samples,
            vec![],
        );
        assert!(
            !report
                .findings
                .iter()
                .any(|f| f.code == "rotation_pivot_drift" || f.code == "off_pivot_rotation"),
            "marching walkers with scattered heads must not trigger false-positive rotation findings: {:?}",
            report.findings
        );
    }

    #[test]
    fn paused_gsap_timeline_without_window_timelines_auto_seeks_in_chromium() {
        let toolchain = MediaToolchain::from_env();
        if toolchain.chromium_path.is_none() {
            return;
        }
        let tokens = solaris_core_ir::BrandPlaybook::solaris_default().tokens;
        let mut proj = Project::new_default("auto_tl_seek", AspectPreset::Vertical9x16);
        let clip = Clip {
            id: "g-auto-tl".into(),
            label: "Doubt Gets Silenced".into(),
            start_sec: 0.0,
            duration_sec: 4.5,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: None,
                    props: serde_json::json!({}),
                    // Intentionally omits `window.__timelines = { main: tl };`
                    inline_html: Some(
                        r##"
                        <div class="clip" data-start="0" data-duration="4.5" style="position:fixed;inset:0;width:100vw;height:100vh;padding:8vh 7vw;background:#080404;">
                          <h1 id="headline" style="font-size:32px;color:#F7F5EF;">DOUBT GETS SILENCED</h1>
                        </div>
                        <script>
                          const tl = gsap.timeline({ paused: true });
                          tl.fromTo('#headline', { y: 12 }, { y: 48, duration: 4.2, ease: 'none' }, 0);
                        </script>"##
                            .to_string().into(),
                    ),
                    motion_assertions: Vec::new(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        };
        track_mut(&mut proj, "g1").clips.push(clip.clone());

        let audit =
            audit_single_gfx_clip_via_chromium(&toolchain, &proj, &tokens, &[], &[], &clip, true)
                .expect("single-clip preflight should succeed")
                .expect("audit expected");
        assert!(
            !audit
                .report
                .findings
                .iter()
                .any(|f| f.code == "sweep_static" || f.code == "dead_stretch"),
            "auto-tracked paused GSAP timeline should seek cleanly without sweep_static: {:?}",
            audit.report.findings
        );
    }

    fn make_gfx_clip(id: &str, start_sec: f64, duration_sec: f64, html: &str) -> Clip {
        Clip {
            id: id.into(),
            label: id.into(),
            start_sec,
            duration_sec,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: None,
                    props: serde_json::json!({}),
                    inline_html: Some(html.to_string().into()),
                    motion_assertions: Vec::new(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        }
    }

    fn make_caption_clip(id: &str, start_sec: f64, duration_sec: f64, y: f64) -> Clip {
        Clip {
            id: id.into(),
            label: id.into(),
            start_sec,
            duration_sec,
            source_in_sec: 0.0,
            transform: Transform2D {
                y,
                ..Transform2D::default()
            },
            audio: AudioSettings::default(),
            payload: ClipKind::Caption {
                caption: CaptionBlock {
                    words: std::sync::Arc::new(vec![]),
                    preset: CaptionPreset::Minimal,
                    font_family: "Sora".into(),
                    highlight_color: "#F7B733".into(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        }
    }

    #[test]
    fn collect_overlay_clips_orders_g1_then_t1_then_t2() {
        let mut proj = Project::new_default("z_order", AspectPreset::Vertical9x16);
        let t2_idx = proj.tracks.iter().position(|t| t.id == "t2").unwrap();
        let t1_idx = proj.tracks.iter().position(|t| t.id == "t1").unwrap();
        let g1_idx = proj.tracks.iter().position(|t| t.id == "g1").unwrap();
        assert!(t2_idx < t1_idx && t1_idx < g1_idx);

        track_mut(&mut proj, "t2").clips.push(make_gfx_clip(
            "t2-title",
            0.0,
            3.0,
            "<div class=\"clip\">T2</div>",
        ));
        track_mut(&mut proj, "t1")
            .clips
            .push(make_caption_clip("t1-cap", 0.0, 3.0, 0.24));
        track_mut(&mut proj, "g1").clips.push(make_gfx_clip(
            "g1-card",
            0.0,
            3.0,
            "<div class=\"clip\">G1</div>",
        ));

        let ids: Vec<&str> = collect_overlay_clips(&proj)
            .into_iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(ids, vec!["g1-card", "t1-cap", "t2-title"]);

        // Muting T1 keeps G1 -> T2 order intact
        track_mut(&mut proj, "t1").muted = true;
        let unmuted_ids: Vec<&str> = collect_overlay_clips(&proj)
            .into_iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(unmuted_ids, vec!["g1-card", "t2-title"]);

        // Soloing T2 isolates only T2 overlays
        track_mut(&mut proj, "t1").muted = false;
        track_mut(&mut proj, "t2").solo = true;
        let solo_ids: Vec<&str> = collect_overlay_clips(&proj)
            .into_iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(solo_ids, vec!["t2-title"]);
    }

    #[test]
    fn cdp_audit_collects_t2_gfx_and_all_text_caption_bands() {
        let mut proj = Project::new_default("t2_cdp_bands", AspectPreset::Vertical9x16);

        let t2_title = make_gfx_clip(
            "t2-title",
            0.0,
            4.0,
            r#"<div class="clip" data-start="0" data-duration="4" style="position:fixed;inset:0;width:100vw;height:100vh;">
              <h1 id="t2-collide" style="position:absolute;top:68vh;left:10vw;font-size:28px;color:#F7F5EF;">T2 TITLE</h1>
            </div>
            <script>
              window.__timelines = {};
              const tl = gsap.timeline({paused:true});
              tl.fromTo('#t2-collide', { y: 4 }, { y: -4, duration: 3.5, ease: 'none' }, 0);
              window.__timelines.main = tl;
            </script>"#,
        );
        let t2_cap = make_caption_clip("t2-cap", 0.0, 4.0, -0.35);
        let t1_cap = make_caption_clip("t1-cap", 0.0, 4.0, 0.24);
        let g1_gfx = make_gfx_clip(
            "g1-hit-t2",
            0.0,
            4.0,
            r#"<div class="clip" data-start="0" data-duration="4" style="position:fixed;inset:0;width:100vw;height:100vh;">
              <div id="g1-collide-t2" style="position:absolute;top:21vh;left:10vw;font-size:24px;color:#F7F5EF;">Hits T2 Band</div>
            </div>
            <script>
              window.__timelines = {};
              const tl = gsap.timeline({paused:true});
              tl.fromTo('#g1-collide-t2', { y: 4 }, { y: -4, duration: 3.5, ease: 'none' }, 0);
              window.__timelines.main = tl;
            </script>"#,
        );

        track_mut(&mut proj, "t2").clips.push(t2_title.clone());
        track_mut(&mut proj, "t2").clips.push(t2_cap.clone());
        track_mut(&mut proj, "t1").clips.push(t1_cap);
        track_mut(&mut proj, "g1").clips.push(g1_gfx.clone());

        let target_ids: Vec<&str> = collect_audit_target_gfx_clips(&proj, None)
            .into_iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(target_ids, vec!["g1-hit-t2", "t2-title"]);

        let cap_clips = collect_audit_caption_clips(&proj);
        let cap_ids: Vec<&str> = cap_clips.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(cap_ids, vec!["t2-cap", "t1-cap"]);

        let g1_bands = compute_caption_band_fracs(&g1_gfx, &cap_clips, true);
        assert_eq!(g1_bands.len(), 2);
        // T2 caption at y=-0.35 -> top_pct=0.227 -> [0.172, 0.292]; T1 at y=0.24 -> top_pct=0.6872 -> [0.6322, 0.7522]
        assert!((g1_bands[0][0] - 0.172).abs() < 1e-3);
        assert!((g1_bands[1][0] - 0.6322).abs() < 1e-3);

        // Self caption id is skipped when computing bands
        let t2_cap_bands = compute_caption_band_fracs(&t2_cap, &cap_clips, true);
        assert_eq!(t2_cap_bands.len(), 1);
        assert!((t2_cap_bands[0][0] - 0.6322).abs() < 1e-3);

        // Soloing T1 excludes T2 captions and T2 GFX targets
        track_mut(&mut proj, "t1").solo = true;
        assert_eq!(
            collect_audit_caption_clips(&proj)
                .into_iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            vec!["t1-cap"]
        );
        assert!(collect_audit_target_gfx_clips(&proj, None).is_empty());
        track_mut(&mut proj, "t1").solo = false;

        let toolchain = MediaToolchain::from_env();
        if toolchain.chromium_path.is_none() {
            return;
        }
        let tokens = solaris_core_ir::BrandPlaybook::solaris_default().tokens;
        let audits = audit_project_gfx_via_chromium(&toolchain, &proj, &tokens, &[], &[], None)
            .expect("CDP audit with T2 GFX + multi-track captions must succeed");
        assert_eq!(audits.len(), 2);
        assert_eq!(audits[0].clip_id, "g1-hit-t2");
        assert_eq!(audits[1].clip_id, "t2-title");
        assert!(
            audits[0]
                .report
                .findings
                .iter()
                .any(|f| f.code == "caption_zone_collision"),
            "g1-hit-t2 should collide with T2 caption band: {:?}",
            audits[0].report.findings
        );
        assert!(
            audits[1]
                .report
                .findings
                .iter()
                .any(|f| f.code == "caption_zone_collision"),
            "t2-title should collide with T1 caption band: {:?}",
            audits[1].report.findings
        );
    }

    #[test]
    fn floating_footage_overlay_skips_first_frame_empty_and_short_dead_stretch() {
        let mk_sample = |painted: bool, ink_ratio: f64, sig: &str| JsAuditSample {
            inner_w: 540.0,
            inner_h: 960.0,
            painted,
            ink_ratio,
            quantized_sig: sig.to_string(),
            raw_sig: sig.to_string(),
            anim_pending: true,
            instant_findings: vec![],
            readable_blocks: vec![],
            rotating_boxes: vec![],
            svg_pointers: vec![],
            svg_hubs: vec![],
            contrast_candidates: vec![],
        };

        let sample_times = vec![0.0, 0.35, 1.0, 2.0, 3.0, 3.85, 4.1];
        let samples = vec![
            (0.0, mk_sample(false, 0.0, "empty")),
            (0.35, mk_sample(true, 0.12, "card-steady")),
            (1.0, mk_sample(true, 0.12, "card-steady")),
            (2.0, mk_sample(true, 0.12, "card-steady")),
            (3.0, mk_sample(true, 0.12, "card-steady")),
            (3.85, mk_sample(true, 0.12, "card-steady")),
            (4.1, mk_sample(true, 0.05, "card-out")),
        ];

        // Floating overlay over video backdrop: skips first_frame_empty and allows 3.5s reading hold (<= 4.5s)
        let floating_over_video = aggregate_clip_samples(
            4.2,
            true,
            false,
            true,
            sample_times.clone(),
            &samples,
            vec![],
        );
        assert!(
            !floating_over_video
                .findings
                .iter()
                .any(|f| f.code == "first_frame_empty" || f.code == "dead_stretch"),
            "floating overlay over video should skip first_frame_empty and 3.5s dead_stretch: {:?}",
            floating_over_video.findings
        );

        // Without video backdrop (zero-asset mode), both checks stay strictly active
        let zero_asset_report = aggregate_clip_samples(
            4.2,
            true,
            false,
            false,
            sample_times.clone(),
            &samples,
            vec![],
        );
        assert!(
            zero_asset_report
                .findings
                .iter()
                .any(|f| f.code == "first_frame_empty"),
            "zero-asset mode must still flag first_frame_empty"
        );
        assert!(
            zero_asset_report
                .findings
                .iter()
                .any(|f| f.code == "dead_stretch"),
            "zero-asset mode must still flag 3.5s dead_stretch"
        );

        // Full-canvas scene over video still enforces first_frame_empty (Issue) and 3.0s dead_stretch
        let full_canvas_report =
            aggregate_clip_samples(4.2, true, true, true, sample_times, &samples, vec![]);
        assert!(
            full_canvas_report
                .findings
                .iter()
                .any(|f| f.code == "first_frame_empty" && f.severity == QaSeverity::Issue),
            "full-canvas scene must still flag first_frame_empty as Issue"
        );
        assert!(
            full_canvas_report
                .findings
                .iter()
                .any(|f| f.code == "dead_stretch"),
            "full-canvas scene must still flag 3.5s dead_stretch"
        );

        // Floating overlay over video holding > 4.5s (e.g. 5.0s static span) still triggers dead_stretch
        let long_times = vec![0.0, 0.35, 2.0, 4.0, 5.35, 5.7];
        let long_samples = vec![
            (0.0, mk_sample(false, 0.0, "empty")),
            (0.35, mk_sample(true, 0.12, "card-steady")),
            (2.0, mk_sample(true, 0.12, "card-steady")),
            (4.0, mk_sample(true, 0.12, "card-steady")),
            (5.35, mk_sample(true, 0.12, "card-steady")),
            (5.7, mk_sample(true, 0.05, "card-out")),
        ];
        let long_floating_report =
            aggregate_clip_samples(5.8, true, false, true, long_times, &long_samples, vec![]);
        assert!(
            long_floating_report
                .findings
                .iter()
                .any(|f| f.code == "dead_stretch"),
            "floating overlay static for 5.0s (> 4.5s) must still flag dead_stretch"
        );

        // Live Chromium CDP verification with v1 video clip + floating g1 card fading in from opacity: 0 and holding 3.5s
        let toolchain = MediaToolchain::from_env();
        if toolchain.chromium_path.is_none() {
            return;
        }
        let tokens = solaris_core_ir::BrandPlaybook::solaris_default().tokens;
        let mut proj = Project::new_default("floating_video_overlay", AspectPreset::Vertical9x16);
        track_mut(&mut proj, "v1").clips.push(Clip {
            id: "v1-main".into(),
            label: "Talking Head".into(),
            start_sec: 0.0,
            duration_sec: 10.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "aroll-1".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });
        let floating_html = r#"
        <div class="clip" data-start="0" data-duration="4.2" style="display:grid;place-items:center;font-family:var(--brand-font-display,Sora);color:var(--brand-ink,#F7F5EF);">
          <div class="lt-card" style="padding:14px 22px;border-radius:16px;background:#1A0E0E;border-left:4px solid #F05A00;opacity:0;">
            <div style="font-size:20px;font-weight:700;color:#F7F5EF;">KEY METRIC</div>
            <div style="font-size:14px;color:#F7B733;margin-top:4px;">3.5s stable reading hold</div>
          </div>
        </div>
        <script>
          window.__timelines = {};
          const tl = gsap.timeline({ paused: true });
          tl.fromTo('.lt-card', { opacity: 0, y: 12 }, { opacity: 1, y: 0, duration: 0.35, ease: 'power2.out' }, 0)
            .to('.lt-card', { opacity: 1, duration: 3.5 }, 0.35)
            .to('.lt-card', { opacity: 0, y: -8, duration: 0.32, immediateRender: false }, 3.85);
          window.__timelines.main = tl;
        </script>"#;
        track_mut(&mut proj, "g1")
            .clips
            .push(make_gfx_clip("g1-float", 0.0, 4.2, floating_html));

        let audits = audit_project_gfx_via_chromium(&toolchain, &proj, &tokens, &[], &[], None)
            .expect("floating overlay CDP audit must succeed");
        assert_eq!(audits.len(), 1);
        let findings = &audits[0].report.findings;
        assert!(
            !findings
                .iter()
                .any(|f| f.code == "first_frame_empty" || f.code == "dead_stretch"),
            "live CDP floating overlay over v1 must not emit first_frame_empty or dead_stretch: {findings:?}"
        );
    }

    #[test]
    fn unreplaced_template_placeholder_flagged_as_issue() {
        // Pure-Rust preservation + severity aggregation check
        let card_html = r#"<div class="clip" data-start="0" data-duration="3.0" style="display:grid;place-items:center;"><div id="quote-card" style="padding:18px 24px;border-radius:16px;background:#1A0E0E;color:#F7F5EF;font-size:20px;">"{{quote}}"</div></div>"#;
        let unresolved_clip = make_gfx_clip("g1-placeholder", 0.0, 3.0, card_html);
        let resolved_html = resolve_gfx_body_html(&unresolved_clip, &[]).unwrap();
        assert!(
            !resolved_html.contains("{{quote}}"),
            "missing props must render as empty string in render mode (matching browser): {resolved_html}"
        );

        let sample = JsAuditSample {
            inner_w: 540.0,
            inner_h: 960.0,
            painted: true,
            ink_ratio: 0.10,
            quantized_sig: "s1".into(),
            raw_sig: "s1".into(),
            anim_pending: false,
            instant_findings: vec![JsInstantFinding {
                code: "unreplaced_placeholder".into(),
                severity: "warning".into(), // aggregate_clip_samples must still enforce QaSeverity::Issue
                selector: "#quote-card".into(),
                message: "Visible element still contains literal template token ({{quote}}).".into(),
                fix_hint: "Provide matching props keys or replace {{placeholder}} with concrete text in inline_html.".into(),
            }],
            readable_blocks: vec![],
            rotating_boxes: vec![],
            svg_pointers: vec![],
            svg_hubs: vec![],
            contrast_candidates: vec![],
        };
        let agg = aggregate_clip_samples(
            3.0,
            false,
            false,
            false,
            vec![0.0],
            &[(0.0, sample)],
            vec![],
        );
        let ph = agg
            .findings
            .iter()
            .find(|f| f.code == "unreplaced_placeholder")
            .expect("unreplaced_placeholder must be emitted");
        assert_eq!(ph.severity, QaSeverity::Issue);

        // Live Chromium CDP verification
        let toolchain = MediaToolchain::from_env();
        if toolchain.chromium_path.is_none() {
            return;
        }
        let tokens = solaris_core_ir::BrandPlaybook::solaris_default().tokens;
        let mut proj =
            Project::new_default("unreplaced_placeholder_cdp", AspectPreset::Vertical9x16);
        let card_with_hidden_html = r#"<div class="clip" data-start="0" data-duration="3.0" style="display:grid;place-items:center;"><div id="quote-card" style="padding:18px 24px;border-radius:16px;background:#1A0E0E;color:#F7F5EF;font-size:20px;">"{{quote}}"</div><div id="hidden-ph" style="display:none;">{{hidden_token}}</div></div>"#;
        let mut placeholder_clip = make_gfx_clip("g1-placeholder", 0.0, 3.0, card_with_hidden_html);
        if let ClipKind::Gfx { ref mut gfx } = placeholder_clip.payload {
            gfx.props = serde_json::json!({
                "quote": "{{quote}}",
                "hidden_token": "{{hidden_token}}"
            });
        }
        track_mut(&mut proj, "g1").clips.push(placeholder_clip);

        let mut resolved_clip = make_gfx_clip("g1-resolved", 4.0, 3.0, card_html);
        if let ClipKind::Gfx { ref mut gfx } = resolved_clip.payload {
            gfx.props = serde_json::json!({ "quote": "Simplicity works." });
        }
        track_mut(&mut proj, "g1").clips.push(resolved_clip);

        let audits = audit_project_gfx_via_chromium(&toolchain, &proj, &tokens, &[], &[], None)
            .expect("placeholder CDP audit must succeed");
        assert_eq!(audits.len(), 2);
        let placeholder_findings: Vec<_> = audits[0]
            .report
            .findings
            .iter()
            .filter(|f| f.code == "unreplaced_placeholder")
            .collect();
        assert_eq!(
            placeholder_findings.len(),
            1,
            "only visible placeholder must fire (display:none ignored): {placeholder_findings:?}"
        );
        let finding = placeholder_findings[0];
        assert_eq!(finding.severity, QaSeverity::Issue);
        assert!(
            finding.message.contains("{{quote}}"),
            "msg={}",
            finding.message
        );
        assert!(
            finding.fix_hint.contains("Provide matching props keys"),
            "fix_hint={}",
            finding.fix_hint
        );
        assert!(
            !audits[1]
                .report
                .findings
                .iter()
                .any(|f| f.code == "unreplaced_placeholder"),
            "matching props must clear unreplaced_placeholder: {:?}",
            audits[1].report.findings
        );
    }

    #[test]
    fn batch_frame_overlays_match_single_frame_pixel_for_pixel_and_isolate_errors() {
        let tokens = solaris_core_ir::BrandPlaybook::solaris_default().tokens;
        let no_chrome = MediaToolchain {
            ffmpeg_path: None,
            ffprobe_path: None,
            chromium_path: None,
            whisper_cli_path: None,
        };

        let mut proj = Project::new_default("batch_overlay_test", AspectPreset::Vertical9x16);
        let gfx_html = r#"<div class="clip" data-start="0" data-duration="3.0" style="width:100%;height:100%;display:grid;place-items:center;"><div id="badge" style="padding:16px 24px;border-radius:14px;background:#1A0E0E;color:#F7F5EF;font-size:28px;font-weight:700;">SOLARIS</div></div><script>window.__solarisOnSeek=function(t){const el=document.getElementById('badge');if(el){el.style.transform='translateY('+Math.round(t*20)+'px)';}};</script>"#;
        track_mut(&mut proj, "g1")
            .clips
            .push(make_gfx_clip("g1-anim", 0.0, 3.0, gfx_html));
        track_mut(&mut proj, "t1").clips.push(Clip {
            id: "t1-cap".into(),
            label: "HELLO WORLD".into(),
            start_sec: 0.0,
            duration_sec: 3.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Caption {
                caption: CaptionBlock {
                    words: std::sync::Arc::new(vec![
                        CaptionWord {
                            text: "HELLO".into(),
                            start_sec: 0.0,
                            end_sec: 1.5,
                        },
                        CaptionWord {
                            text: "WORLD".into(),
                            start_sec: 1.5,
                            end_sec: 3.0,
                        },
                    ]),
                    preset: CaptionPreset::Minimal,
                    font_family: "Sora".into(),
                    highlight_color: "#F7B733".into(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });

        // Empty timestamps -> Ok(empty) even without Chromium
        assert!(
            render_batch_frame_overlays_via_chromium(
                &no_chrome,
                &proj,
                &[],
                &tokens,
                &[],
                &[],
                Path::new("/tmp"),
            )
            .unwrap()
            .is_empty()
        );

        // No active overlays at requested timestamps -> Ok with error isolation for invalid timestamp
        let no_ov_res = render_batch_frame_overlays_via_chromium(
            &no_chrome,
            &proj,
            &[5.0, -1.0],
            &tokens,
            &[],
            &[],
            Path::new("/tmp"),
        )
        .unwrap();
        assert_eq!(no_ov_res.len(), 2);
        assert!(no_ov_res[0].as_ref().unwrap().is_empty());
        assert!(matches!(no_ov_res[1], Err(MediaError::ParseError(_))));

        // Active overlays without Chromium -> Err(ToolchainUnavailable)
        assert!(matches!(
            render_batch_frame_overlays_via_chromium(
                &no_chrome,
                &proj,
                &[0.5, 2.0],
                &tokens,
                &[],
                &[],
                Path::new("/tmp"),
            ),
            Err(MediaError::ToolchainUnavailable(_))
        ));

        // Live Chromium pixel-for-pixel equivalence & Z-order verification
        let toolchain = MediaToolchain::from_env();
        if toolchain.chromium_path.is_none() {
            return;
        }
        let tmp_root =
            std::env::temp_dir().join(format!("solaris_batch_ov_test_{}", uuid::Uuid::new_v4()));
        let batch_dir = tmp_root.join("batch");
        let query_times = [0.25, 1.0, 2.25, -0.5, 5.0];
        let batch_res = render_batch_frame_overlays_via_chromium(
            &toolchain,
            &proj,
            &query_times,
            &tokens,
            &[],
            &[],
            &batch_dir,
        )
        .expect("batch overlay render must succeed");
        assert_eq!(batch_res.len(), query_times.len());
        assert!(matches!(batch_res[3], Err(MediaError::ParseError(_))));
        assert!(batch_res[4].as_ref().unwrap().is_empty());

        for (idx, &ts) in [0.25, 1.0, 2.25].iter().enumerate() {
            let batch_paths = batch_res[idx]
                .as_ref()
                .expect("valid timestamp must succeed");
            let single_dir = tmp_root.join(format!("single_{idx}"));
            let single_paths = render_batch_frame_overlays_via_chromium(
                &toolchain,
                &proj,
                &[ts],
                &tokens,
                &[],
                &[],
                &single_dir,
            )
            .expect("single-timestamp batch overlay render must succeed")
            .into_iter()
            .next()
            .expect("single-timestamp batch must return one entry")
            .expect("single-timestamp overlay render must succeed");
            assert_eq!(
                batch_paths.len(),
                single_paths.len(),
                "overlay layer count mismatch at {ts}s"
            );
            assert_eq!(batch_paths.len(), 2, "expected G1 + T1 layers at {ts}s");
            for (layer_idx, (bp, sp)) in batch_paths.iter().zip(single_paths.iter()).enumerate() {
                let b_bytes = fs::read(bp).unwrap();
                let s_bytes = fs::read(sp).unwrap();
                let (bw, bh, brgba) = crate::frames::decode_png_rgba(&b_bytes).unwrap();
                let (sw, sh, srgba) = crate::frames::decode_png_rgba(&s_bytes).unwrap();
                assert_eq!(
                    (bw, bh),
                    (sw, sh),
                    "dimension mismatch at {ts}s layer {layer_idx}"
                );
                assert_eq!(
                    brgba, srgba,
                    "pixel mismatch between batch and single-frame overlay at {ts}s layer {layer_idx}"
                );
            }
        }

        let _ = fs::remove_dir_all(&tmp_root);
    }

    #[test]
    fn merge_json_props_merges_nested_objects_and_respects_null_overrides() {
        let defaults = serde_json::json!({
            "title": "Default Title",
            "theme": {
                "accent": "#F05A00",
                "bg": "#080404",
                "badge": { "label": "NEW", "visible": true }
            },
            "count": 10
        });
        let overrides = serde_json::json!({
            "title": "Custom Title",
            "theme": {
                "accent": "#F7B733",
                "badge": { "label": "LIVE" }
            },
            "extra": "added"
        });
        let merged = merge_json_props(&defaults, &overrides);
        assert_eq!(
            merged,
            serde_json::json!({
                "title": "Custom Title",
                "theme": {
                    "accent": "#F7B733",
                    "bg": "#080404",
                    "badge": { "label": "LIVE", "visible": true }
                },
                "count": 10,
                "extra": "added"
            })
        );

        assert_eq!(
            merge_json_props(&defaults, &serde_json::Value::Null),
            defaults
        );
        assert_eq!(
            merge_json_props(&defaults, &serde_json::json!("scalar")),
            serde_json::json!("scalar")
        );
    }

    #[test]
    fn interpolate_props_supports_dotted_keys_escaping_raw_mode_and_cursor_options() {
        let props = serde_json::json!({
            "headline": "<script>alert(\"x\")</script> & 'ok'",
            "stats": {
                "count": 42,
                "active": true
            },
            "flat.key": "direct",
            "nested": { "obj": { "inner": 1 } }
        });

        let template = "<h1>{{headline}}</h1><p>{{ stats.count }} / {{stats.active}} / {{flat.key}} / {{missing}} / {{nested.obj}}</p>";
        let escaped = interpolate_props(
            template,
            &props,
            PropInterpolationOptions {
                escape_html: true,
                skip_invalid_span: false,
            },
        );
        assert_eq!(
            escaped,
            "<h1>&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt; &amp; &#39;ok&#39;</h1><p>42 / true / direct /  / {{nested.obj}}</p>"
        );

        let raw = interpolate_props(
            template,
            &props,
            PropInterpolationOptions {
                escape_html: false,
                skip_invalid_span: true,
            },
        );
        assert_eq!(
            raw,
            "<h1><script>alert(\"x\")</script> & 'ok'</h1><p>42 / true / direct / {{missing}} / {{nested.obj}}</p>"
        );

        // Invalid-key cursor behavior:
        // - JS object literal `{{a: 1}}` is preserved in both modes.
        // - Nested `{{bad {{stats.count}}}}` resolves inner `{{stats.count}}` when `skip_invalid_span: false`,
        //   but skips past the first `}}` when `skip_invalid_span: true`.
        let nested_template = "const obj = {{a: 1}}; {{bad {{stats.count}}}}";
        let render_mode = interpolate_props(
            nested_template,
            &props,
            PropInterpolationOptions {
                escape_html: true,
                skip_invalid_span: false,
            },
        );
        assert_eq!(render_mode, "const obj = {{a: 1}}; {{bad 42}}");

        let qa_mode = interpolate_props(
            nested_template,
            &props,
            PropInterpolationOptions {
                escape_html: false,
                skip_invalid_span: true,
            },
        );
        assert_eq!(qa_mode, "const obj = {{a: 1}}; {{bad {{stats.count}}}}");
    }

    #[test]
    fn interpolate_props_and_build_overlay_html_match_browser_parity() {
        let props = serde_json::json!({
            "title": "Solaris",
            "subtitle": null
        });
        let rendered = interpolate_props(
            "<div>{{title}}|{{subtitle}}|{{missing}}|{{a: 1}}</div>",
            &props,
            PropInterpolationOptions {
                escape_html: true,
                skip_invalid_span: false,
            },
        );
        assert_eq!(rendered, "<div>Solaris|||{{a: 1}}</div>");

        let tokens = BrandTokens {
            bg: "#080404".into(),
            surface: "#1A0E0E".into(),
            ink: "#F7F5EF".into(),
            accent: "#F05A00".into(),
            accent_secondary: "#F7B733".into(),
            font_display: "Sora".into(),
            font_body: "Sora".into(),
        };

        for invalid_dur in [f64::NAN, -2.0, 0.0, f64::INFINITY] {
            let html = build_overlay_html("<div>Hi</div>", &tokens, &[], invalid_dur, 0.0);
            assert!(
                html.contains("\"duration\":3.0"),
                "expected invalid duration {invalid_dur:?} to fall back to 3.0s"
            );
        }

        let tiny_html = build_overlay_html("<div>Hi</div>", &tokens, &[], 0.02, 0.0);
        assert!(
            tiny_html.contains("\"duration\":0.1"),
            "expected tiny positive duration to clamp to >= 0.1s"
        );
    }

    #[test]
    fn resolve_gfx_audit_worker_count_bounds_parallelism_cleanly() {
        assert_eq!(resolve_gfx_audit_worker_count_with_cores(0, 8, None), 1);
        assert_eq!(resolve_gfx_audit_worker_count_with_cores(1, 8, None), 1);
        assert_eq!(resolve_gfx_audit_worker_count_with_cores(1, 8, Some(4)), 1);
        assert_eq!(resolve_gfx_audit_worker_count_with_cores(2, 8, None), 2);
        assert_eq!(resolve_gfx_audit_worker_count_with_cores(6, 2, None), 2);
        assert_eq!(resolve_gfx_audit_worker_count_with_cores(6, 16, None), 4);
        assert_eq!(resolve_gfx_audit_worker_count_with_cores(6, 0, None), 1);
        assert_eq!(resolve_gfx_audit_worker_count_with_cores(6, 16, Some(0)), 4);
        assert_eq!(resolve_gfx_audit_worker_count_with_cores(6, 2, Some(3)), 3);
        assert_eq!(resolve_gfx_audit_worker_count_with_cores(3, 16, Some(6)), 3);
        assert_eq!(
            resolve_gfx_audit_worker_count_with_cores(12, 16, Some(99)),
            8
        );
        assert_eq!(resolve_gfx_audit_worker_count_with_cores(6, 16, Some(1)), 1);
    }

    #[test]
    fn parallel_audit_pool_preserves_order_dispatches_concurrently_and_fails_fast() {
        use std::sync::Barrier;

        // 1. Concurrent dispatch + deterministic ordering (earlier clips finish slower + skipped item)
        let worker_sessions = AtomicUsize::new(0);
        let active_workers = AtomicUsize::new(0);
        let max_concurrent = AtomicUsize::new(0);
        let barrier = Barrier::new(3);

        let items = vec!["clip-0", "clip-1", "clip-2", "clip-3", "clip-4", "clip-5"];
        let results = run_parallel_audit_pool(
            items,
            3,
            || {
                let id = worker_sessions.fetch_add(1, Ordering::SeqCst);
                barrier.wait();
                Ok(id)
            },
            |_worker_id, clip_idx, label| {
                let current = active_workers.fetch_add(1, Ordering::SeqCst) + 1;
                max_concurrent.fetch_max(current, Ordering::SeqCst);
                // Invert latency so higher indices finish sooner than lower indices.
                let delay_ms = ((6 - clip_idx) as u64) * 8;
                std::thread::sleep(Duration::from_millis(delay_ms));
                active_workers.fetch_sub(1, Ordering::SeqCst);
                if clip_idx == 2 {
                    return Ok(None);
                }
                Ok(Some((clip_idx, label.to_string())))
            },
        )
        .expect("parallel audit pool must succeed");

        assert_eq!(worker_sessions.load(Ordering::SeqCst), 3);
        assert!(
            max_concurrent.load(Ordering::SeqCst) >= 2,
            "expected concurrent worker execution, got max_concurrent={}",
            max_concurrent.load(Ordering::SeqCst)
        );
        assert_eq!(
            results,
            vec![
                (0, "clip-0".to_string()),
                (1, "clip-1".to_string()),
                (3, "clip-3".to_string()),
                (4, "clip-4".to_string()),
                (5, "clip-5".to_string()),
            ]
        );

        // 2. Fail-fast on worker error: stops pulling remaining queue items and returns first error.
        let processed = AtomicUsize::new(0);
        let err = run_parallel_audit_pool(
            (0..20usize).collect(),
            4,
            || Ok(()),
            |_, clip_idx, _| {
                processed.fetch_add(1, Ordering::SeqCst);
                if clip_idx == 1 {
                    return Err(MediaError::ProcessFailed("boom-at-clip-1".to_string()));
                }
                std::thread::sleep(Duration::from_millis(20));
                Ok(Some(clip_idx))
            },
        )
        .expect_err("parallel audit pool must return worker error");
        assert!(
            matches!(err, MediaError::ProcessFailed(ref msg) if msg == "boom-at-clip-1"),
            "unexpected error: {err:?}"
        );
        assert!(
            processed.load(Ordering::SeqCst) < 12,
            "expected fail-fast abort before draining all 20 items, processed={}",
            processed.load(Ordering::SeqCst)
        );

        // 3. Fail-fast on worker init error.
        let init_err = run_parallel_audit_pool(
            vec![0usize, 1, 2, 3],
            2,
            || Err::<(), MediaError>(MediaError::ProcessFailed("init-failed".to_string())),
            |_, idx, _| Ok(Some(idx)),
        )
        .expect_err("worker init failure must propagate");
        assert!(
            matches!(init_err, MediaError::ProcessFailed(ref msg) if msg == "init-failed"),
            "unexpected init error: {init_err:?}"
        );
    }

    #[test]
    fn cdp_parallel_audit_matches_sequential_output_when_chrome_available() {
        let toolchain = MediaToolchain::from_env();
        if toolchain.chromium_path.is_none() {
            return;
        }
        let tokens = solaris_core_ir::BrandPlaybook::solaris_default().tokens;
        let mut proj = Project::new_default("cdp_parallel_equiv", AspectPreset::Vertical9x16);

        let make_clip = |id: &str, start: f64, dur: f64, html: &str| Clip {
            id: id.into(),
            label: id.into(),
            start_sec: start,
            duration_sec: dur,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: None,
                    props: serde_json::json!({}),
                    inline_html: Some(html.to_string().into()),
                    motion_assertions: Vec::new(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        };

        let clips = [
            (
                "g-clip-1",
                0.0,
                4.0,
                r#"
                <div class="clip" data-start="0" data-duration="4" style="position:fixed;inset:0;width:100vw;height:100vh;padding:8vh 7vw;background:#080404;">
                  <h1 id="h1" style="font-size:32px;color:#F7F5EF;">SCENE ONE TITLE</h1>
                </div>
                <script>
                  window.__timelines = {};
                  const tl = gsap.timeline({paused: true});
                  tl.fromTo('#h1', { y: 12 }, { y: -6, duration: 3.8, ease: 'none' }, 0);
                  window.__timelines.main = tl;
                </script>"#,
            ),
            (
                "g-clip-2",
                4.0,
                4.5,
                r#"
                <div class="clip" data-start="0" data-duration="4.5" style="position:fixed;inset:0;width:100vw;height:100vh;">
                  <div id="tiny2" style="position:absolute;top:12vh;left:8vw;font-size:9px;color:#F7F5EF;">Tiny text</div>
                  <div id="card2" style="position:absolute;top:36vh;left:8vw;padding:16px;background:linear-gradient(135deg,#1A0E0E,#241414);">
                    <p id="bad2" style="font-size:18px;color:#2E1C1C;">Low contrast text</p>
                  </div>
                </div>
                <script>
                  window.__timelines = {};
                  const tl = gsap.timeline({paused: true});
                  tl.fromTo('#card2', { y: 10 }, { y: -10, duration: 4.2, ease: 'none' }, 0);
                  window.__timelines.main = tl;
                </script>"#,
            ),
            (
                "g-clip-3",
                8.5,
                4.0,
                r#"
                <div class="clip" data-start="0" data-duration="4" style="position:fixed;inset:0;width:100vw;height:100vh;">
                  <h1 id="frozen3" style="position:absolute;top:14vh;left:8vw;font-size:24px;color:#F7F5EF;">Frozen Scene</h1>
                </div>
                <script>
                  const unused = gsap.timeline({paused: false});
                </script>"#,
            ),
            (
                "g-clip-4",
                12.5,
                4.0,
                r#"
                <div class="clip" data-start="0" data-duration="4" style="position:fixed;inset:0;width:100vw;height:100vh;padding:8vh 7vw;background:#080404;">
                  <div id="clip4" style="position:absolute;top:20vh;left:8vw;width:72px;height:22px;overflow:hidden;white-space:nowrap;font-size:20px;color:#F7F5EF;">Overflowing Clip Four Headline</div>
                </div>
                <script>
                  window.__timelines = {};
                  const tl = gsap.timeline({paused: true});
                  tl.fromTo('#clip4', { x: 0 }, { x: 18, duration: 3.6, ease: 'none' }, 0);
                  window.__timelines.main = tl;
                </script>"#,
            ),
        ];

        for (id, start, dur, html) in clips {
            track_mut(&mut proj, "g1")
                .clips
                .push(make_clip(id, start, dur, html));
        }

        let seq_start = Instant::now();
        let seq = audit_project_gfx_via_chromium_with_workers(
            &toolchain,
            &proj,
            &tokens,
            &[],
            &[],
            None,
            Some(1),
        )
        .expect("sequential CDP audit must succeed");
        let seq_elapsed = seq_start.elapsed();

        let par_start = Instant::now();
        let par = audit_project_gfx_via_chromium_with_workers(
            &toolchain,
            &proj,
            &tokens,
            &[],
            &[],
            None,
            Some(4),
        )
        .expect("parallel CDP audit must succeed");
        let par_elapsed = par_start.elapsed();

        eprintln!(
            "CDP 4-clip audit benchmark: sequential={:.1}ms parallel(4w)={:.1}ms",
            seq_elapsed.as_secs_f64() * 1000.0,
            par_elapsed.as_secs_f64() * 1000.0
        );

        assert_eq!(seq.len(), 4);
        assert_eq!(par.len(), seq.len());
        for (s, p) in seq.iter().zip(par.iter()) {
            assert_eq!(p.clip_id, s.clip_id);
            assert_eq!(p.clip_label, s.clip_label);
            assert_eq!(p.clip_start_sec, s.clip_start_sec);
            assert_eq!(p.report.findings.len(), s.report.findings.len());
            for (sf, pf) in s.report.findings.iter().zip(p.report.findings.iter()) {
                assert_eq!(pf.code, sf.code);
                assert_eq!(pf.severity, sf.severity);
                assert_eq!(pf.selector, sf.selector);
                assert_eq!(pf.measured_ratio, sf.measured_ratio);
                assert_eq!(pf.suggested_color, sf.suggested_color);
                assert_eq!(pf.timestamp_sec, sf.timestamp_sec);
            }
        }
    }

    #[test]
    fn escape_ffconcat_path_handles_spaces_quotes_and_windows_backslashes() {
        assert_eq!(
            escape_ffconcat_path(Path::new("/tmp/my export/o'reilly/cap '1'.png")),
            "'/tmp/my export/o'\\''reilly/cap '\\''1'\\''.png'"
        );
        assert_eq!(
            escape_ffconcat_path(Path::new(r"C:\Users\Jane Doe\o'connor\caption_1.png")),
            r"'C:\Users\Jane Doe\o'\''connor\caption_1.png'"
        );
    }

    #[test]
    fn ffconcat_playlist_preserves_exact_duration_sums_gaps_trailing_repeat_and_escaping() {
        let tmp =
            std::env::temp_dir().join(format!("solaris_ffconcat_unit_{}", Uuid::new_v4().simple()));
        let spaced_dir = tmp.join("o'reilly dir");
        fs::create_dir_all(&spaced_dir).unwrap();

        let slices = vec![
            OverlayImageSpec::single(spaced_dir.join("word '0'.png"), 1.0, 1.333333),
            OverlayImageSpec::single(spaced_dir.join("word '1'.png"), 1.333333, 2.0),
            // 0.75s inter-clip gap between 2.0 and 2.75
            OverlayImageSpec::single(spaced_dir.join("word '2'.png"), 2.75, 3.5),
        ];

        let mut lane_counter = 0;
        let mut gap_cache = None;
        let packed = pack_caption_run_into_lanes(
            vec![slices],
            &spaced_dir,
            64,
            36,
            &mut lane_counter,
            &mut gap_cache,
        )
        .unwrap();

        assert_eq!(packed.len(), 1);
        assert!(packed[0].is_concat);
        assert!(!packed[0].is_sequence);
        assert!((packed[0].start_sec - 1.0).abs() < 1e-9);
        assert!((packed[0].end_sec - 3.5).abs() < 1e-9);

        let gap_png = gap_cache.expect("gap PNG must be created for non-adjacent clips");
        assert!(gap_png.exists());
        let (gw, gh, gap_rgba) = decode_png_rgba(&fs::read(&gap_png).unwrap()).unwrap();
        assert_eq!((gw, gh), (64, 36));
        assert!(gap_rgba.iter().all(|&b| b == 0));

        let text = fs::read_to_string(&packed[0].path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "ffconcat version 1.0");

        let mut dur_sum = 0.0_f64;
        let mut file_lines = Vec::new();
        for line in &lines[1..] {
            if let Some(rest) = line.strip_prefix("duration ") {
                dur_sum += rest.parse::<f64>().unwrap();
            } else if line.starts_with("file ") {
                file_lines.push(*line);
            }
        }

        // Exact duration sum must match (lane_end - lane_start) = 2.5s
        assert!(
            (dur_sum - 2.5).abs() < 1e-6,
            "expected duration sum 2.5, got {dur_sum:.9} in:\n{text}"
        );
        // 3 words + 1 gap + 1 trailing repeat of final word = 5 `file` directives
        assert_eq!(file_lines.len(), 5, "unexpected playlist:\n{text}");
        // Second-to-last and last `file` directives must match (trailing repeat)
        assert_eq!(file_lines[3], file_lines[4]);
        // Final line in file must be the repeated `file` directive (no trailing duration)
        assert_eq!(*lines.last().unwrap(), file_lines[4]);
        // Escaped single quotes & spaces must appear in playlist
        assert!(text.contains("o'\\''reilly dir/word '\\''2'\\''.png"));
        // Gap PNG must be referenced between word 1 and word 2
        assert!(file_lines[2].contains("caption_gap_transparent.png"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn ffconcat_300_word_duration_sum_has_zero_cumulative_drift() {
        let tmp =
            std::env::temp_dir().join(format!("solaris_ffconcat_300w_{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&tmp).unwrap();

        let word_count = 300usize;
        let word_dur = 180.0 / (word_count as f64); // 0.6s per word -> 180.0s total
        let mut slices = Vec::with_capacity(word_count);
        for i in 0..word_count {
            let start = (i as f64) * word_dur;
            let end = ((i + 1) as f64) * word_dur;
            slices.push(OverlayImageSpec::single(
                tmp.join(format!("caption_1_{i}.png")),
                start,
                end,
            ));
        }

        let mut lane_counter = 0;
        let mut gap_cache = None;
        let packed = pack_caption_run_into_lanes(
            vec![slices],
            &tmp,
            1920,
            1080,
            &mut lane_counter,
            &mut gap_cache,
        )
        .unwrap();

        assert_eq!(packed.len(), 1);
        assert!(packed[0].is_concat);
        assert!(
            gap_cache.is_none(),
            "contiguous 300-word lane should not create an unused gap PNG"
        );

        let text = fs::read_to_string(&packed[0].path).unwrap();
        let dur_sum: f64 = text
            .lines()
            .filter_map(|l| l.strip_prefix("duration "))
            .map(|v| v.parse::<f64>().unwrap())
            .sum();
        assert!(
            (dur_sum - 180.0).abs() < 1e-6,
            "expected exact 180.0s duration sum, got {dur_sum:.9}"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn overlapping_captions_split_into_separate_lanes_and_preserve_g1_t1_t2_z_order() {
        let tmp = std::env::temp_dir().join(format!(
            "solaris_ffconcat_zorder_{}",
            Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&tmp).unwrap();

        // Layer 0 = G1 (GFX), Layer 1 = T1 (two overlapping multi-word captions),
        // Layer 2 = T2 (non-overlapping multi-word caption)
        let rendered_clips = vec![
            (
                0usize,
                false,
                vec![OverlayImageSpec::single(tmp.join("g1_card.png"), 0.0, 6.0)],
            ),
            (
                1usize,
                true,
                vec![
                    OverlayImageSpec::single(tmp.join("t1_a_w0.png"), 0.0, 1.5),
                    OverlayImageSpec::single(tmp.join("t1_a_w1.png"), 1.5, 3.0),
                ],
            ),
            (
                1usize,
                true,
                vec![
                    OverlayImageSpec::single(tmp.join("t1_b_w0.png"), 2.0, 3.5),
                    OverlayImageSpec::single(tmp.join("t1_b_w1.png"), 3.5, 5.0),
                ],
            ),
            (
                2usize,
                true,
                vec![
                    OverlayImageSpec::single(tmp.join("t2_w0.png"), 0.0, 1.0),
                    OverlayImageSpec::single(tmp.join("t2_w1.png"), 1.0, 2.0),
                ],
            ),
        ];

        let specs = pack_rendered_overlay_runs(rendered_clips, &tmp, 64, 36).unwrap();

        // Expected Z-order:
        // [0] G1 static PNG
        // [1] T1 lane 1 (t1_a: 0..3)
        // [2] T1 lane 2 (t1_b: 2..5, spilled because it overlaps t1_a)
        // [3] T2 lane 1 (t2: 0..2, never merged with T1)
        assert_eq!(specs.len(), 4);
        assert!(!specs[0].is_concat);
        assert!(specs[0].path.ends_with("g1_card.png"));

        assert!(specs[1].is_concat);
        assert!((specs[1].start_sec - 0.0).abs() < 1e-6);
        assert!((specs[1].end_sec - 3.0).abs() < 1e-6);
        let t1_lane1 = fs::read_to_string(&specs[1].path).unwrap();
        assert!(t1_lane1.contains("t1_a_w0.png"));
        assert!(t1_lane1.contains("t1_a_w1.png"));
        assert!(!t1_lane1.contains("t1_b_w0.png"));

        assert!(specs[2].is_concat);
        assert!((specs[2].start_sec - 2.0).abs() < 1e-6);
        assert!((specs[2].end_sec - 5.0).abs() < 1e-6);
        let t1_lane2 = fs::read_to_string(&specs[2].path).unwrap();
        assert!(t1_lane2.contains("t1_b_w0.png"));
        assert!(t1_lane2.contains("t1_b_w1.png"));

        assert!(specs[3].is_concat);
        assert!((specs[3].start_sec - 0.0).abs() < 1e-6);
        assert!((specs[3].end_sec - 2.0).abs() < 1e-6);
        let t2_lane = fs::read_to_string(&specs[3].path).unwrap();
        assert!(t2_lane.contains("t2_w0.png"));
        assert!(t2_lane.contains("t2_w1.png"));
        assert!(!t2_lane.contains("t1_"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn render_project_overlays_packs_multi_word_captions_into_concat_not_o_w_singles() {
        let toolchain = MediaToolchain::from_env();
        if toolchain.chromium_path.is_none() {
            return;
        }
        let tmp = std::env::temp_dir().join(format!(
            "solaris_caption_concat_reg_{}",
            Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&tmp).unwrap();

        let mut proj = Project::new_default("caption_concat_reg", AspectPreset::Landscape16x9);
        proj.canvas.width = 640;
        proj.canvas.height = 360;

        // Add 2 non-overlapping multi-word caption clips (8 words total) on T1 with a gap
        let mk_words = |base: f64, words: &[&str]| -> Vec<solaris_core_ir::CaptionWord> {
            words
                .iter()
                .enumerate()
                .map(|(i, text)| solaris_core_ir::CaptionWord {
                    text: (*text).to_string(),
                    start_sec: base + (i as f64) * 0.4,
                    end_sec: base + ((i + 1) as f64) * 0.4,
                })
                .collect()
        };
        let mut cap1 = make_caption_clip("t1-cap-1", 0.5, 1.6, 0.8);
        if let ClipKind::Caption { caption } = &mut cap1.payload {
            caption.words =
                std::sync::Arc::new(mk_words(0.5, &["Solaris", "packs", "word", "captions"]));
        }
        let mut cap2 = make_caption_clip("t1-cap-2", 2.6, 1.6, 0.8);
        if let ClipKind::Caption { caption } = &mut cap2.payload {
            caption.words =
                std::sync::Arc::new(mk_words(2.6, &["into", "one", "concat", "stream"]));
        }
        track_mut(&mut proj, "t1").clips.push(cap1);
        track_mut(&mut proj, "t1").clips.push(cap2);

        let tokens = solaris_core_ir::BrandPlaybook::solaris_default().tokens;
        let mut progress_events = 0usize;
        let specs = render_project_overlays_via_chromium_with_progress(
            &toolchain,
            &proj,
            &tokens,
            &[],
            &[],
            &tmp,
            |_| {
                progress_events += 1;
            },
        )
        .expect("Chromium overlay render must succeed");

        // Regression assertion: must emit 1 packed concat spec, NOT 8 single-image specs
        assert_eq!(
            specs.len(),
            1,
            "expected 1 packed concat spec for 8 non-overlapping caption words, got {}",
            specs.len()
        );
        assert!(specs[0].is_concat);
        assert!(!specs[0].is_sequence);
        assert!(progress_events >= 8);
        assert!(specs[0].path.exists());

        let playlist = fs::read_to_string(&specs[0].path).unwrap();
        assert!(playlist.starts_with("ffconcat version 1.0\n"));
        assert!(playlist.contains("caption_gap_transparent.png"));

        let _ = fs::remove_dir_all(&tmp);
    }

    struct FakeAuditSession {
        id: usize,
        resets: usize,
        fail_next_reset: bool,
        dropped_counter: Arc<AtomicUsize>,
    }

    impl PoolableAuditSession for FakeAuditSession {
        fn reset_for_audit(
            &mut self,
            _css_w: u32,
            _css_h: u32,
            _dpr: f64,
        ) -> Result<(), MediaError> {
            self.resets += 1;
            if self.fail_next_reset {
                return Err(MediaError::ProcessFailed(
                    "refused non-opaque top-level frame URL 'https://evil.example'".to_string(),
                ));
            }
            Ok(())
        }
    }

    impl Drop for FakeAuditSession {
        fn drop(&mut self) {
            self.dropped_counter.fetch_add(1, Ordering::AcqRel);
        }
    }

    #[tokio::test]
    async fn cdp_session_pool_reuses_warm_session_and_resets_before_and_after() {
        let shutdown = CancellationToken::new();
        let pool = Arc::new(CdpSessionPoolCore::<FakeAuditSession>::new(
            CdpAuditSessionPoolConfig {
                max_sessions: 2,
                idle_ttl: Duration::from_secs(60),
                max_reuse_count: 100,
            },
            shutdown,
        ));
        let next_id = Arc::new(AtomicUsize::new(1));
        let dropped = Arc::new(AtomicUsize::new(0));
        let chrome = PathBuf::from("/fake/chrome");

        let mut seen = Vec::new();
        for _ in 0..5 {
            let next_id_c = Arc::clone(&next_id);
            let dropped_c = Arc::clone(&dropped);
            let (id, resets_at_work) = pool
                .execute(
                    chrome.clone(),
                    390,
                    844,
                    2.0,
                    move || {
                        Ok(FakeAuditSession {
                            id: next_id_c.fetch_add(1, Ordering::AcqRel),
                            resets: 0,
                            fail_next_reset: false,
                            dropped_counter: dropped_c,
                        })
                    },
                    |s| Ok((s.id, s.resets)),
                )
                .await
                .expect("pooled audit should succeed");
            seen.push((id, resets_at_work));
        }

        // All 5 calls reused session #1; each call performed pre- and post-audit reset.
        assert_eq!(seen, vec![(1, 1), (1, 3), (1, 5), (1, 7), (1, 9)]);
        assert_eq!(dropped.load(Ordering::Acquire), 0);
        let stats = pool.stats();
        assert_eq!(stats.cold_launches, 1);
        assert_eq!(stats.warm_reuses, 4);
        assert_eq!(stats.idle_sessions, 1);
        assert_eq!(stats.active_sessions, 0);

        assert_eq!(pool.drain(), 1);
        assert_eq!(dropped.load(Ordering::Acquire), 1);
    }

    #[tokio::test]
    async fn cdp_session_pool_bounds_concurrent_permits() {
        let shutdown = CancellationToken::new();
        let pool = Arc::new(CdpSessionPoolCore::<FakeAuditSession>::new(
            CdpAuditSessionPoolConfig {
                max_sessions: 2,
                idle_ttl: Duration::from_secs(60),
                max_reuse_count: 100,
            },
            shutdown,
        ));
        let next_id = Arc::new(AtomicUsize::new(1));
        let dropped = Arc::new(AtomicUsize::new(0));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));

        let mut handles = Vec::new();
        for i in 0..8 {
            let pool_c = Arc::clone(&pool);
            let next_id_c = Arc::clone(&next_id);
            let dropped_c = Arc::clone(&dropped);
            let in_flight_c = Arc::clone(&in_flight);
            let max_in_flight_c = Arc::clone(&max_in_flight);
            handles.push(tokio::spawn(async move {
                pool_c
                    .execute(
                        PathBuf::from("/fake/chrome"),
                        390,
                        844,
                        2.0,
                        move || {
                            Ok(FakeAuditSession {
                                id: next_id_c.fetch_add(1, Ordering::AcqRel),
                                resets: 0,
                                fail_next_reset: false,
                                dropped_counter: dropped_c,
                            })
                        },
                        move |_s| {
                            let cur = in_flight_c.fetch_add(1, Ordering::AcqRel) + 1;
                            max_in_flight_c.fetch_max(cur, Ordering::AcqRel);
                            std::thread::sleep(Duration::from_millis(25));
                            in_flight_c.fetch_sub(1, Ordering::AcqRel);
                            Ok(i)
                        },
                    )
                    .await
                    .expect("concurrent task should succeed")
            }));
        }

        let mut results = Vec::new();
        for h in handles {
            results.push(h.await.expect("join"));
        }
        results.sort_unstable();
        assert_eq!(results, (0..8).collect::<Vec<_>>());
        assert!(
            max_in_flight.load(Ordering::Acquire) <= 2,
            "concurrent work exceeded pool cap of 2"
        );
        let stats = pool.stats();
        assert!(stats.peak_active_sessions <= 2);
        assert!(stats.cold_launches <= 2);
        assert_eq!(stats.cold_launches + stats.warm_reuses, 8);
    }

    #[tokio::test]
    async fn cdp_session_pool_evicts_unhealthy_sessions_on_error_and_reset_failure() {
        let shutdown = CancellationToken::new();
        let pool = Arc::new(CdpSessionPoolCore::<FakeAuditSession>::new(
            CdpAuditSessionPoolConfig {
                max_sessions: 2,
                idle_ttl: Duration::from_secs(60),
                max_reuse_count: 100,
            },
            shutdown,
        ));
        let next_id = Arc::new(AtomicUsize::new(1));
        let dropped = Arc::new(AtomicUsize::new(0));
        let chrome = PathBuf::from("/fake/chrome");

        // 1. Audit work returns an error -> session #1 is evicted and dropped immediately.
        let err = pool
            .execute(
                chrome.clone(),
                390,
                844,
                2.0,
                {
                    let next_id = Arc::clone(&next_id);
                    let dropped = Arc::clone(&dropped);
                    move || {
                        Ok(FakeAuditSession {
                            id: next_id.fetch_add(1, Ordering::AcqRel),
                            resets: 0,
                            fail_next_reset: false,
                            dropped_counter: dropped,
                        })
                    }
                },
                |_s| Err::<(), MediaError>(MediaError::ProcessFailed("simulated timeout".into())),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("simulated timeout"));
        assert_eq!(dropped.load(Ordering::Acquire), 1);
        assert_eq!(pool.stats().idle_sessions, 0);
        assert_eq!(pool.stats().unhealthy_evictions, 1);

        // 2. Post-audit reset fails (e.g., opaque-origin violation) -> session #2 is evicted & never reused.
        let id2 = pool
            .execute(
                chrome.clone(),
                390,
                844,
                2.0,
                {
                    let next_id = Arc::clone(&next_id);
                    let dropped = Arc::clone(&dropped);
                    move || {
                        Ok(FakeAuditSession {
                            id: next_id.fetch_add(1, Ordering::AcqRel),
                            resets: 0,
                            fail_next_reset: false,
                            dropped_counter: dropped,
                        })
                    }
                },
                |s| {
                    s.fail_next_reset = true;
                    Ok(s.id)
                },
            )
            .await
            .expect("audit returned Ok before post-reset failure");
        assert_eq!(id2, 2);
        assert_eq!(dropped.load(Ordering::Acquire), 2);
        assert_eq!(pool.stats().idle_sessions, 0);
        assert_eq!(pool.stats().unhealthy_evictions, 2);

        // 3. Next checkout must launch a brand new healthy session #3.
        let id3 = pool
            .execute(
                chrome,
                390,
                844,
                2.0,
                {
                    let next_id = Arc::clone(&next_id);
                    let dropped = Arc::clone(&dropped);
                    move || {
                        Ok(FakeAuditSession {
                            id: next_id.fetch_add(1, Ordering::AcqRel),
                            resets: 0,
                            fail_next_reset: false,
                            dropped_counter: dropped,
                        })
                    }
                },
                |s| Ok(s.id),
            )
            .await
            .expect("healthy launch");
        assert_eq!(id3, 3);
        assert_eq!(pool.stats().idle_sessions, 1);
    }

    #[tokio::test]
    async fn cdp_session_pool_recycles_after_max_reuse_threshold() {
        let shutdown = CancellationToken::new();
        let pool = Arc::new(CdpSessionPoolCore::<FakeAuditSession>::new(
            CdpAuditSessionPoolConfig {
                max_sessions: 2,
                idle_ttl: Duration::from_secs(60),
                max_reuse_count: 3,
            },
            shutdown,
        ));
        let next_id = Arc::new(AtomicUsize::new(1));
        let dropped = Arc::new(AtomicUsize::new(0));
        let chrome = PathBuf::from("/fake/chrome");

        let mut ids = Vec::new();
        for _ in 0..4 {
            let next_id_c = Arc::clone(&next_id);
            let dropped_c = Arc::clone(&dropped);
            let id = pool
                .execute(
                    chrome.clone(),
                    390,
                    844,
                    2.0,
                    move || {
                        Ok(FakeAuditSession {
                            id: next_id_c.fetch_add(1, Ordering::AcqRel),
                            resets: 0,
                            fail_next_reset: false,
                            dropped_counter: dropped_c,
                        })
                    },
                    |s| Ok(s.id),
                )
                .await
                .expect("audit");
            ids.push(id);
        }

        // First 3 audits share session #1, then #1 is recycled and 4th audit launches #2.
        assert_eq!(ids, vec![1, 1, 1, 2]);
        assert_eq!(dropped.load(Ordering::Acquire), 1);
        let stats = pool.stats();
        assert_eq!(stats.cold_launches, 2);
        assert_eq!(stats.warm_reuses, 2);
        assert_eq!(stats.max_reuse_recycles, 1);
    }

    #[tokio::test]
    async fn cdp_session_pool_reaps_idle_sessions_after_ttl() {
        let shutdown = CancellationToken::new();
        let pool = Arc::new(CdpSessionPoolCore::<FakeAuditSession>::new(
            CdpAuditSessionPoolConfig {
                max_sessions: 2,
                idle_ttl: Duration::from_millis(40),
                max_reuse_count: 100,
            },
            shutdown,
        ));
        let dropped = Arc::new(AtomicUsize::new(0));
        let dropped_c = Arc::clone(&dropped);

        let _ = pool
            .execute(
                PathBuf::from("/fake/chrome"),
                390,
                844,
                2.0,
                move || {
                    Ok(FakeAuditSession {
                        id: 1,
                        resets: 0,
                        fail_next_reset: false,
                        dropped_counter: dropped_c,
                    })
                },
                |s| Ok(s.id),
            )
            .await
            .expect("audit");

        assert_eq!(pool.stats().idle_sessions, 1);
        assert_eq!(dropped.load(Ordering::Acquire), 0);

        tokio::time::sleep(Duration::from_millis(60)).await;
        let reaped = pool.reap_idle_async().await;
        assert_eq!(reaped, 1);
        assert_eq!(dropped.load(Ordering::Acquire), 1);
        assert_eq!(pool.stats().idle_sessions, 0);
        assert_eq!(pool.stats().idle_evictions, 1);
    }

    #[tokio::test]
    async fn cdp_session_pool_drains_and_rejects_on_shutdown() {
        let shutdown = CancellationToken::new();
        let pool = Arc::new(CdpSessionPoolCore::<FakeAuditSession>::new(
            CdpAuditSessionPoolConfig {
                max_sessions: 2,
                idle_ttl: Duration::from_secs(60),
                max_reuse_count: 100,
            },
            shutdown.clone(),
        ));
        let dropped = Arc::new(AtomicUsize::new(0));
        let dropped_c = Arc::clone(&dropped);

        let _ = pool
            .execute(
                PathBuf::from("/fake/chrome"),
                390,
                844,
                2.0,
                move || {
                    Ok(FakeAuditSession {
                        id: 1,
                        resets: 0,
                        fail_next_reset: false,
                        dropped_counter: dropped_c,
                    })
                },
                |s| Ok(s.id),
            )
            .await
            .expect("audit");
        assert_eq!(pool.stats().idle_sessions, 1);

        shutdown.cancel();
        let drained = pool.drain_async().await;
        assert_eq!(drained, 1);
        assert_eq!(dropped.load(Ordering::Acquire), 1);
        assert_eq!(pool.stats().idle_sessions, 0);
        assert_eq!(pool.stats().shutdown_drains, 1);

        // Subsequent checkouts must fail cleanly once shut down.
        let post_shutdown = pool
            .execute(
                PathBuf::from("/fake/chrome"),
                390,
                844,
                2.0,
                || unreachable!("must not launch after shutdown"),
                |_s| Ok(()),
            )
            .await;
        assert!(post_shutdown.is_err());
    }

    #[tokio::test]
    async fn cdp_session_pool_reserves_interactive_permit_during_export() {
        for (max_sessions, expected_export_cap) in [(1usize, 1usize), (2, 1), (4, 3)] {
            let shutdown = CancellationToken::new();
            let pool = Arc::new(CdpSessionPoolCore::<FakeAuditSession>::new(
                CdpAuditSessionPoolConfig {
                    max_sessions,
                    idle_ttl: Duration::from_secs(60),
                    max_reuse_count: 100,
                },
                shutdown,
            ));

            let export_permits = pool
                .acquire_permits(8, CdpPoolLane::Export)
                .await
                .expect("export permits");
            assert_eq!(
                export_permits.len(),
                expected_export_cap,
                "export lane must cap at {expected_export_cap} for max_sessions={max_sessions}"
            );

            if max_sessions >= 2 {
                // Interactive request must complete immediately without waiting for export permits.
                let interactive_res = tokio::time::timeout(
                    Duration::from_millis(200),
                    pool.acquire_one_permit(CdpPoolLane::Interactive),
                )
                .await
                .expect("interactive permit must not block behind export")
                .expect("interactive permit ok");
                drop(interactive_res);
            }

            drop(export_permits);
        }
    }

    #[tokio::test]
    async fn cdp_session_pool_concurrent_multi_worker_acquire_never_deadlocks() {
        let shutdown = CancellationToken::new();
        let pool = Arc::new(CdpSessionPoolCore::<FakeAuditSession>::new(
            CdpAuditSessionPoolConfig {
                max_sessions: 3,
                idle_ttl: Duration::from_secs(60),
                max_reuse_count: 100,
            },
            shutdown,
        ));
        let next_id = Arc::new(AtomicUsize::new(1));
        let dropped = Arc::new(AtomicUsize::new(0));
        let chrome = PathBuf::from("/fake/chrome");

        let work = async {
            let mut handles = Vec::new();
            for i in 0..8usize {
                let pool_c = Arc::clone(&pool);
                let next_id_c = Arc::clone(&next_id);
                let dropped_c = Arc::clone(&dropped);
                let chrome_c = chrome.clone();
                let lane = if i % 2 == 0 {
                    CdpPoolLane::Interactive
                } else {
                    CdpPoolLane::Export
                };
                handles.push(tokio::spawn(async move {
                    let permits = pool_c
                        .acquire_permits(3, lane)
                        .await
                        .expect("permits acquired");
                    assert!(!permits.is_empty());
                    if lane == CdpPoolLane::Export {
                        assert!(permits.len() <= 2);
                    }
                    tokio::task::spawn_blocking(move || {
                        let mut leases = Vec::with_capacity(permits.len());
                        for permit in permits {
                            let next_id_l = Arc::clone(&next_id_c);
                            let dropped_l = Arc::clone(&dropped_c);
                            let mut lease = pool_c
                                .checkout_or_launch_with_permit(
                                    permit,
                                    chrome_c.clone(),
                                    640,
                                    360,
                                    1.0,
                                    move || {
                                        Ok(FakeAuditSession {
                                            id: next_id_l.fetch_add(1, Ordering::AcqRel),
                                            resets: 0,
                                            fail_next_reset: false,
                                            dropped_counter: dropped_l,
                                        })
                                    },
                                )
                                .expect("checkout ok");
                            lease.mark_healthy();
                            leases.push(lease);
                        }
                        std::thread::sleep(Duration::from_millis(15));
                        drop(leases);
                    })
                    .await
                    .expect("blocking join");
                }));
            }
            for h in handles {
                h.await.expect("task join");
            }
        };

        tokio::time::timeout(Duration::from_secs(5), work)
            .await
            .expect("concurrent multi-worker acquire must not deadlock");

        let stats = pool.stats();
        assert!(
            stats.peak_active_sessions <= 3,
            "peak active sessions exceeded cap of 3: {stats:?}"
        );
        assert!(
            stats.cold_launches <= 3,
            "cold launches exceeded cap of 3: {stats:?}"
        );
        assert!(
            stats.warm_reuses > 0,
            "expected warm reuses across concurrent workers: {stats:?}"
        );
        assert_eq!(stats.active_sessions, 0);
        let drained = pool.drain_async().await;
        assert_eq!(drained, stats.idle_sessions);
        assert_eq!(dropped.load(Ordering::Acquire) as u64, stats.cold_launches);
    }

    #[tokio::test]
    async fn cdp_session_pool_pooled_vs_unpooled_parity_for_qa_preview_and_export() {
        let toolchain = MediaToolchain::from_env();
        if toolchain.chromium_path.is_none() {
            return;
        }

        let tmp = std::env::temp_dir().join(format!(
            "solaris_cdp_pool_parity_{}",
            Uuid::new_v4().simple()
        ));
        let unpooled_prev_dir = tmp.join("unpooled_prev");
        let pooled_prev_dir = tmp.join("pooled_prev");
        let unpooled_exp_dir = tmp.join("unpooled_exp");
        let pooled_exp_dir = tmp.join("pooled_exp");
        fs::create_dir_all(&tmp).unwrap();

        let mut proj = Project::new_default("pool_parity", AspectPreset::Landscape16x9);
        proj.canvas.width = 640;
        proj.canvas.height = 360;

        let g1_html = r##"<div class="clip" data-start="0" data-duration="3" style="position:fixed;inset:0;padding:24px;"><div style="background:#1A0E0E;color:#F7F5EF;padding:12px;font-size:20px;">PARITY G1 CARD</div></div>"##;
        let t2_html = r##"<div class="clip" data-start="0" data-duration="3" style="position:fixed;inset:0;display:flex;align-items:flex-end;justify-content:flex-end;padding:24px;"><div style="background:#F05A00;color:#F7F5EF;padding:8px 12px;font-size:16px;">T2 BADGE</div></div>"##;
        track_mut(&mut proj, "g1")
            .clips
            .push(make_gfx_clip("g1-parity", 0.0, 3.0, g1_html));
        track_mut(&mut proj, "t1")
            .clips
            .push(make_caption_clip("t1-parity", 0.0, 3.0, 0.85));
        track_mut(&mut proj, "t2")
            .clips
            .push(make_gfx_clip("t2-parity", 0.0, 3.0, t2_html));

        let tokens = solaris_core_ir::BrandPlaybook::solaris_default().tokens;
        let shutdown = CancellationToken::new();
        let pool = CdpAuditSessionPool::new(
            CdpAuditSessionPoolConfig {
                max_sessions: 2,
                idle_ttl: Duration::from_secs(60),
                max_reuse_count: 100,
            },
            shutdown.clone(),
        );

        // 1. Project QA DOM audit parity
        let unpooled_audits =
            audit_project_gfx_via_chromium(&toolchain, &proj, &tokens, &[], &[], None)
                .expect("unpooled QA audit");
        let pooled_audits = pool
            .audit_project_gfx(
                toolchain.clone(),
                proj.clone(),
                tokens.clone(),
                vec![],
                vec![],
                None,
            )
            .await
            .expect("pooled QA audit");
        assert_eq!(pooled_audits, unpooled_audits);

        // 2. Preview batch overlay parity (including G1 -> T1 -> T2 Z-order)
        let timestamps = vec![0.5, 1.5, 2.5];
        let unpooled_batch = render_batch_frame_overlays_via_chromium(
            &toolchain,
            &proj,
            &timestamps,
            &tokens,
            &[],
            &[],
            &unpooled_prev_dir,
        )
        .expect("unpooled batch preview");
        let pooled_batch = pool
            .render_batch_frame_overlays(
                toolchain.clone(),
                proj.clone(),
                timestamps.clone(),
                tokens.clone(),
                vec![],
                vec![],
                pooled_prev_dir.clone(),
            )
            .await
            .expect("pooled batch preview");
        assert_eq!(pooled_batch.len(), unpooled_batch.len());
        for (u_res, p_res) in unpooled_batch.iter().zip(pooled_batch.iter()) {
            let u_paths = u_res.as_ref().expect("unpooled ts ok");
            let p_paths = p_res.as_ref().expect("pooled ts ok");
            assert_eq!(p_paths.len(), 3, "must emit G1, T1, T2 layers in Z-order");
            assert_eq!(p_paths.len(), u_paths.len());
            for (u_p, p_p) in u_paths.iter().zip(p_paths.iter()) {
                assert_eq!(
                    fs::read(p_p).unwrap(),
                    fs::read(u_p).unwrap(),
                    "pooled preview PNG {:?} must match unpooled {:?}",
                    p_p,
                    u_p
                );
            }
        }

        // 3. Export overlay render parity (including G1 -> T1 -> T2 Z-order)
        let unpooled_specs = render_project_overlays_via_chromium_with_progress(
            &toolchain,
            &proj,
            &tokens,
            &[],
            &[],
            &unpooled_exp_dir,
            |_| {},
        )
        .expect("unpooled export overlay");
        let pooled_specs = pool
            .render_project_overlays_with_progress(
                toolchain.clone(),
                proj.clone(),
                tokens.clone(),
                vec![],
                vec![],
                pooled_exp_dir.clone(),
                |_| {},
            )
            .await
            .expect("pooled export overlay");
        assert_eq!(pooled_specs.len(), 3, "must emit G1, T1, T2 export specs");
        assert_eq!(pooled_specs.len(), unpooled_specs.len());
        for (u_spec, p_spec) in unpooled_specs.iter().zip(pooled_specs.iter()) {
            assert!((u_spec.start_sec - p_spec.start_sec).abs() < 1e-6);
            assert!((u_spec.end_sec - p_spec.end_sec).abs() < 1e-6);
            assert_eq!(u_spec.is_concat, p_spec.is_concat);
            assert_eq!(u_spec.is_sequence, p_spec.is_sequence);
            assert_eq!(
                fs::read(&p_spec.path).unwrap(),
                fs::read(&u_spec.path).unwrap(),
                "pooled export PNG {:?} must match unpooled {:?}",
                p_spec.path,
                u_spec.path
            );
        }

        let stats = pool.stats();
        assert!(
            stats.warm_reuses > 0,
            "cross-workflow parity test must reuse warm sessions: {stats:?}"
        );
        assert!(stats.peak_active_sessions <= 2);

        shutdown.cancel();
        let _ = pool.drain_async().await;
        assert_eq!(pool.stats().idle_sessions, 0);
        let _ = fs::remove_dir_all(&tmp);
    }
}
