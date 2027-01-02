//! Pure-Rust localhost HTTP server (`std::net::TcpListener`) with auto-port fallback,
//! thread-per-connection dispatch, strict localhost CSRF guard, and graceful shutdown.

use crate::api_bgm;
use crate::api_blocking;
use crate::api_edit;
use crate::api_keyframe;
use crate::api_live_gpu;
use crate::api_media_repair;
use crate::api_objects;
use crate::api_project;
use crate::api_remarks;
use crate::api_watch;
use crate::http::{read_http_request, verify_localhost_security, HttpRequest, HttpResponse};
use crate::state::WebStudioState;
use crate::ui_assets;
use std::io;
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct WebServerConfig {
    pub workspace_dir: PathBuf,
    pub port: u16,
    pub auto_port_fallback: bool,
    pub lang_override: Option<String>,
    pub demo: bool,
}

impl Default for WebServerConfig {
    fn default() -> Self {
        Self {
            workspace_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            port: 38420,
            auto_port_fallback: true,
            lang_override: None,
            demo: false,
        }
    }
}

pub struct WebServerHandle {
    pub port: u16,
    pub base_url: String,
    pub state: Arc<Mutex<WebStudioState>>,
    shutdown: Arc<AtomicBool>,
    join_handle: Option<JoinHandle<()>>,
}

impl WebServerHandle {
    pub fn url(&self) -> &str {
        &self.base_url
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn shutdown(&mut self) {
        if !self.shutdown.swap(true, Ordering::SeqCst) {
            let _ = TcpStream::connect(("127.0.0.1", self.port));
        }
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for WebServerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn bind_localhost_listener(port: u16, auto_fallback: bool) -> Result<(TcpListener, u16), String> {
    if port == 0 {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .map_err(|e| format!("failed to bind 127.0.0.1:0: {e}"))?;
        let actual = listener
            .local_addr()
            .map_err(|e| format!("local_addr failed: {e}"))?
            .port();
        return Ok((listener, actual));
    }

    match TcpListener::bind(("127.0.0.1", port)) {
        Ok(listener) => Ok((listener, port)),
        Err(first_err) if auto_fallback && first_err.kind() == io::ErrorKind::AddrInUse => {
            for offset in 1..=32u16 {
                let Some(cand) = port.checked_add(offset) else {
                    break;
                };
                if let Ok(listener) = TcpListener::bind(("127.0.0.1", cand)) {
                    return Ok((listener, cand));
                }
            }
            let listener = TcpListener::bind(("127.0.0.1", 0))
                .map_err(|e| format!("failed to bind fallback port after {port}: {e}"))?;
            let actual = listener
                .local_addr()
                .map_err(|e| format!("local_addr failed: {e}"))?
                .port();
            Ok((listener, actual))
        }
        Err(e) => Err(format!("failed to bind 127.0.0.1:{port}: {e}")),
    }
}

pub fn start_web_server(cfg: WebServerConfig) -> Result<WebServerHandle, String> {
    let initial = if cfg.demo {
        WebStudioState::load_demo(&cfg.workspace_dir, cfg.lang_override.as_deref())
    } else {
        WebStudioState::load_workspace(&cfg.workspace_dir, cfg.lang_override.as_deref())
    };
    let state = Arc::new(Mutex::new(initial));
    let (listener, actual_port) = bind_localhost_listener(cfg.port, cfg.auto_port_fallback)?;
    let shutdown = Arc::new(AtomicBool::new(false));

    let state_loop = Arc::clone(&state);
    let shutdown_loop = Arc::clone(&shutdown);
    let join_handle = thread::Builder::new()
        .name("vcue-web-accept".to_string())
        .spawn(move || {
            for incoming in listener.incoming() {
                if shutdown_loop.load(Ordering::SeqCst) {
                    break;
                }
                match incoming {
                    Ok(stream) => {
                        let st = Arc::clone(&state_loop);
                        let _ = thread::Builder::new()
                            .name("vcue-web-conn".to_string())
                            .spawn(move || handle_connection(stream, st));
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        if shutdown_loop.load(Ordering::SeqCst) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(10));
                    }
                }
            }
        })
        .map_err(|e| format!("failed to spawn accept thread: {e}"))?;

    Ok(WebServerHandle {
        port: actual_port,
        base_url: format!("http://127.0.0.1:{actual_port}"),
        state,
        shutdown,
        join_handle: Some(join_handle),
    })
}

fn handle_connection(mut stream: TcpStream, state: Arc<Mutex<WebStudioState>>) {
    let req = match read_http_request(&mut stream) {
        Ok(Some(req)) => req,
        Ok(None) => return,
        Err(msg) => {
            let _ = HttpResponse::bad_request(msg).write_to(&mut stream);
            return;
        }
    };
    let is_head = req.method == "HEAD";
    let resp = dispatch_request(&req, &state).with_head_only(is_head);
    let _ = resp.write_to(&mut stream);
}

pub fn dispatch_request(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    if let Err(msg) = verify_localhost_security(req) {
        return HttpResponse::forbidden(msg);
    }

    if req.method == "OPTIONS" {
        return HttpResponse::no_content();
    }

    let method = if req.method == "HEAD" {
        "GET"
    } else {
        req.method.as_str()
    };

    // Embedded UI assets
    if method == "GET" {
        match req.path.as_str() {
            "/" | "/index.html" => return HttpResponse::ok_html(ui_assets::render_index_html()),
            "/app.css" => return HttpResponse::ok_css(ui_assets::render_app_css()),
            "/app.js" => return HttpResponse::ok_js(ui_assets::render_app_js()),
            "/favicon.ico" => return HttpResponse::no_content(),
            _ => {}
        }
    }

    // Media streaming (with strict canonicalized workspace traversal guard + 206 Range support)
    if method == "GET" && req.raw_path.starts_with("/api/media/") {
        return api_media_repair::handle_media_get(req, state);
    }

    // V10 Unified Watch & zero-refresh version poller routes
    if let Some(resp) = api_watch::try_route(method, req, state) {
        return resp;
    }

    // Project, filesystem, language, theme, undo/redo routes
    if let Some(resp) = api_project::try_route(method, req, state) {
        return resp;
    }

    // Shot, character, line, audio/BGM editing routes
    if let Some(resp) = api_edit::try_route(method, req, state) {
        return resp;
    }

    // Shot first-frame (keyframe) candidate/approval/mode routes
    if let Some(resp) = api_keyframe::try_route(method, req, state) {
        return resp;
    }

    // Chapter BGM candidate draft import & selection routes
    if let Some(resp) = api_bgm::try_route(method, req, state) {
        return resp;
    }

    // V8 Director remarks list / add / reply routes
    if let Some(resp) = api_remarks::try_route(method, req, state) {
        return resp;
    }

    // Canonical objects (`3. Objects`) list, add, edit, lock, link, ref import, and gen request routes
    if let Some(resp) = api_objects::try_route(method, req, state) {
        return resp;
    }

    // 2D/3D spatial blocking, shared sets, 2D animatics, and Blender bridge routes
    if let Some(resp) = api_blocking::try_route(method, req, state) {
        return resp;
    }

    // Single-shot explicit user-confirmed live ComfyUI GPU routes
    if let Some(resp) = api_live_gpu::try_route(method, req, state) {
        return resp;
    }

    // Video, 4-step repair, and chapter export routes
    if let Some(resp) = api_media_repair::try_route(method, req, state) {
        return resp;
    }

    if req.path.starts_with("/api/") {
        HttpResponse::not_found(format!("unknown API route: {} {}", req.method, req.path))
    } else {
        HttpResponse::not_found(format!("not found: {}", req.path))
    }
}
