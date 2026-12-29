//! Integration tests for Web Studio `/api/live-gpu/status`, `/api/live-gpu/submit`,
//! `/api/live-gpu/cancel`, embedded UI button safety, and P0-1 concurrent Web Studio edits
//! surviving a live GPU render intact.
//!
//! NEVER contacts real `http://127.0.0.1:18191` — uses ephemeral `127.0.0.1:0` fake servers.

use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use vcue_core::v4_sample::*;
use vcue_job::{ModelCatalog, MODELS_V1_FILENAME, STANDARD_COMFYUI_NODES};
use vcue_model::{ENV_VCUE_GPU_POLICY_PATH, ENV_VCUE_RESERVED_GPUS};
use vcue_splice::{synthesize_shot_mp4, SynthTierStyle, SynthVisualSpec};
use vcue_web::{start_web_server, ui_assets, WebServerConfig};

fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

struct PolicyEnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_env: Option<String>,
    prev_path: Option<String>,
    prev_tmp: Option<String>,
}

impl PolicyEnvGuard {
    fn set(reserved: Option<&str>, policy_path: Option<&Path>) -> Self {
        let lock = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let prev_env = std::env::var(ENV_VCUE_RESERVED_GPUS).ok();
        let prev_path = std::env::var(ENV_VCUE_GPU_POLICY_PATH).ok();
        let prev_tmp = std::env::var("TMPDIR").ok();
        let td = std::env::temp_dir().join(format!("vcue_t_web_{}", std::process::id()));
        let _ = fs::create_dir_all(&td);
        std::env::set_var("TMPDIR", &td);
        match reserved {
            Some(v) => std::env::set_var(ENV_VCUE_RESERVED_GPUS, v),
            None => std::env::remove_var(ENV_VCUE_RESERVED_GPUS),
        }
        match policy_path {
            Some(p) => std::env::set_var(ENV_VCUE_GPU_POLICY_PATH, p),
            None => std::env::remove_var(ENV_VCUE_GPU_POLICY_PATH),
        }
        Self { _lock: lock, prev_env, prev_path, prev_tmp }
    }
}

impl Drop for PolicyEnvGuard {
    fn drop(&mut self) {
        match &self.prev_env {
            Some(v) => std::env::set_var(ENV_VCUE_RESERVED_GPUS, v),
            None => std::env::remove_var(ENV_VCUE_RESERVED_GPUS),
        }
        match &self.prev_path {
            Some(v) => std::env::set_var(ENV_VCUE_GPU_POLICY_PATH, v),
            None => std::env::remove_var(ENV_VCUE_GPU_POLICY_PATH),
        }
        match &self.prev_tmp {
            Some(v) => std::env::set_var("TMPDIR", v),
            None => std::env::remove_var("TMPDIR"),
        }
    }
}

fn temp_ws(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(1);
    let d = std::env::temp_dir().join(format!(
        "vcue_web_live_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn http_req(port: u16, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let _ = s.set_read_timeout(Some(Duration::from_secs(15)));
    let payload = body.map(|v| serde_json::to_vec(v).unwrap()).unwrap_or_default();
    let req = if body.is_some() {
        format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        )
    } else {
        format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        )
    };
    s.write_all(req.as_bytes()).unwrap();
    if !payload.is_empty() {
        s.write_all(&payload).unwrap();
    }
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).unwrap();
    let he = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let hdr = String::from_utf8_lossy(&raw[..he]);
    let status: u16 = hdr.lines().next().unwrap().split_whitespace().nth(1).unwrap().parse().unwrap();
    let val: Value = serde_json::from_slice(&raw[he + 4..]).unwrap_or(json!({}));
    (status, val)
}

#[derive(Default)]
struct FakeComfySt {
    posts: usize,
    ready: bool,
    running: Vec<String>,
    interrupts: usize,
    mp4: Vec<u8>,
}

struct FakeComfy {
    port: u16,
    st: Arc<Mutex<FakeComfySt>>,
    stop: Arc<AtomicBool>,
}

impl FakeComfy {
    fn start(frames: u32, ready: bool) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert_ne!(port, 18191);
        l.set_nonblocking(true).unwrap();

        let d = temp_ws("comfy_mp4");
        let p = d.join("o.mp4");
        synthesize_shot_mp4(
            &p,
            &SynthVisualSpec::new(
                SAMPLE_WIDTH,
                SAMPLE_HEIGHT,
                SAMPLE_FPS,
                frames,
                5,
                SynthTierStyle::Draft,
                "web",
            ),
        )
        .unwrap();
        let st = Arc::new(Mutex::new(FakeComfySt {
            ready,
            mp4: fs::read(&p).unwrap(),
            ..Default::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (st2, stop2) = (Arc::clone(&st), Arc::clone(&stop));
        thread::spawn(move || {
            while !stop2.load(Ordering::SeqCst) {
                match l.accept() {
                    Ok((mut c, _)) => {
                        let st = Arc::clone(&st2);
                        thread::spawn(move || {
                            let _ = c.set_read_timeout(Some(Duration::from_secs(5)));
                            let mut buf = Vec::new();
                            let mut tmp = [0u8; 4096];
                            let he = loop {
                                match c.read(&mut tmp) {
                                    Ok(0) => return,
                                    Ok(n) => {
                                        buf.extend_from_slice(&tmp[..n]);
                                        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                            break i + 4;
                                        }
                                    }
                                    Err(_) => return,
                                }
                            };
                            let h = String::from_utf8_lossy(&buf[..he]).into_owned();
                            let cl: usize = h
                                .lines()
                                .find_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    k.trim().eq_ignore_ascii_case("content-length").then(|| v.trim().parse().ok()).flatten()
                                })
                                .unwrap_or(0);
                            while buf.len() < he + cl {
                                match c.read(&mut tmp) {
                                    Ok(0) => break,
                                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                                    Err(_) => return,
                                }
                            }
                            let body = &buf[he..(he + cl).min(buf.len())];
                            let line = h.lines().next().unwrap_or("");
                            let mut g = st.lock().unwrap();
                            let send = |s: &mut TcpStream, code: u16, ct: &str, b: &[u8]| {
                                let _ = s.write_all(format!("HTTP/1.1 {code} OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len()).as_bytes());
                                let _ = s.write_all(b);
                            };
                            if line.starts_with("POST /upload/image") {
                                send(&mut c, 200, "application/json", br#"{"name":"up.png","subfolder":"","type":"input"}"#);
                            } else if line.starts_with("POST /prompt") {
                                let v: Value = serde_json::from_slice(body).unwrap_or(json!({}));
                                for n in v["prompt"].as_object().unwrap().values() {
                                    assert!(STANDARD_COMFYUI_NODES.contains(&n["class_type"].as_str().unwrap_or("")));
                                }
                                g.posts += 1;
                                let id = v["prompt_id"].as_str().unwrap_or("p1").to_string();
                                if !g.ready {
                                    g.running.push(id.clone());
                                }
                                send(&mut c, 200, "application/json", json!({"prompt_id": id}).to_string().as_bytes());
                            } else if line.starts_with("GET /queue") {
                                let r: Vec<Value> = g.running.iter().enumerate().map(|(i, id)| json!([i, id])).collect();
                                send(&mut c, 200, "application/json", json!({"queue_running": r, "queue_pending": []}).to_string().as_bytes());
                            } else if line.starts_with("POST /interrupt") {
                                g.interrupts += 1;
                                let v: Value = serde_json::from_slice(body).unwrap_or(json!({}));
                                if let Some(pid) = v.get("prompt_id").and_then(Value::as_str) {
                                    g.running.retain(|id| id != pid);
                                } else {
                                    g.running.clear();
                                }
                                send(&mut c, 200, "application/json", b"{}");
                            } else if line.starts_with("GET /history/") {
                                let id = &line.split_whitespace().nth(1).unwrap()["/history/".len()..];
                                let resp = if g.ready {
                                    json!({ id: { "status": { "status_str": "success", "completed": true, "messages": [["execution_start", {"prompt_id": id, "timestamp": 1_735_400_000_000u64}], ["execution_success", {"prompt_id": id, "timestamp": 1_735_400_011_500u64}]] }, "outputs": { "9": { "videos": [{ "filename": "o.mp4", "subfolder": "", "type": "output" }] } } } })
                                } else {
                                    json!({})
                                };
                                send(&mut c, 200, "application/json", resp.to_string().as_bytes());
                            } else if line.starts_with("GET /view") {
                                let m = g.mp4.clone();
                                send(&mut c, 200, "video/mp4", &m);
                            } else {
                                send(&mut c, 200, "application/json", b"{}");
                            }
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        });
        Self { port, st, stop }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

impl Drop for FakeComfy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

#[test]
fn web_studio_live_gpu_routes_guards_concurrent_edit_merge_and_cancel() {
    let ws = temp_ws("studio");
    create_gen09_sample_project(&ws).unwrap();
    let missing = ws.join("missing.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

    // Verify embedded UI contains explicit click control and NEVER auto-submits on boot
    let js = ui_assets::render_app_js();
    assert!(js.contains("/api/live-gpu/submit"));
    assert!(js.contains("/api/live-gpu/cancel"));
    assert!(js.contains("data-act=\"video-live-gpu\""));
    assert!(js.contains("explicit_user_confirmed: true"));

    let comfy = FakeComfy::start(SAMPLE_SHOT1_FRAMES, false);
    let mut web = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        auto_port_fallback: true,
        lang_override: Some("en".into()),
        demo: false,
    })
    .unwrap();
    assert_ne!(web.port(), 18191);
    web.state
        .lock()
        .unwrap()
        .live_gpu
        .set_test_endpoint_override(Some(comfy.url()));

    // 1. Default status has allow_live_gpu=false
    let (st_code, st_body) = http_req(web.port(), "GET", "/api/live-gpu/status", None);
    assert_eq!(st_code, 200);
    assert_eq!(st_body["allow_live_gpu"], false);

    // 2. Submit refused without explicit_user_confirmed=true
    let (c1, _) = http_req(
        web.port(),
        "POST",
        "/api/live-gpu/submit",
        Some(&json!({ "shot_id": SAMPLE_SHOT1_ID })),
    );
    assert_eq!(c1, 403);

    // 3. Submit refused while allow_live_gpu=false
    let (c2, _) = http_req(
        web.port(),
        "POST",
        "/api/live-gpu/submit",
        Some(&json!({ "shot_id": SAMPLE_SHOT1_ID, "explicit_user_confirmed": true })),
    );
    assert_eq!(c2, 403);
    assert_eq!(comfy.st.lock().unwrap().posts, 0);

    // 4. Enable allow_live_gpu=true on disk -> start render in background thread,
    //    edit a dialogue line via Web Studio REST API DURING render, then let render finish!
    let mut cat = ModelCatalog::default_pre_gpu();
    cat.allow_live_gpu = true;
    cat.save_atomic(ws.join(MODELS_V1_FILENAME)).unwrap();

    let web_port = web.port();
    let h = thread::spawn(move || {
        http_req(
            web_port,
            "POST",
            "/api/live-gpu/submit",
            Some(&json!({
                "shot_id": SAMPLE_SHOT1_ID,
                "tier": "draft",
                "explicit_user_confirmed": true
            })),
        )
    });

    // Wait until fake ComfyUI received POST /prompt
    let t0 = Instant::now();
    while comfy.st.lock().unwrap().posts < 1 {
        assert!(t0.elapsed().as_secs() < 10);
        thread::sleep(Duration::from_millis(5));
    }

    // Concurrent edit via Web Studio API during active render!
    let (edit_code, _) = http_req(
        web.port(),
        "POST",
        "/api/line/update",
        Some(&json!({ "line_idx": 0, "text": "web studio concurrent edit" })),
    );
    assert_eq!(edit_code, 200);

    // Finish render and verify BOTH new live take AND concurrent edit exist in WebStudioState!
    comfy.st.lock().unwrap().ready = true;
    let (sub_code, sub_body) = h.join().unwrap();
    assert_eq!(sub_code, 200, "submit failed: {sub_body}");
    assert_eq!(sub_body["ok"], true);
    let new_take_id = sub_body["report"]["take_id"].as_str().unwrap().to_string();

    let (get_code, state_json) = http_req(web.port(), "GET", "/api/state", None);
    assert_eq!(get_code, 200);
    assert_eq!(
        state_json["project"]["lines"][0]["text"],
        "web studio concurrent edit",
        "concurrent Web Studio edit must survive live GPU completion!"
    );
    assert!(
        state_json["project"]["takes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == new_take_id),
        "new live GPU take must be reloaded into WebStudioState"
    );

    // 5. Cancel route interrupts an in-flight render cleanly
    comfy.st.lock().unwrap().ready = false;
    let posts_before = comfy.st.lock().unwrap().posts;
    let h_cancel = thread::spawn(move || {
        http_req(
            web_port,
            "POST",
            "/api/live-gpu/submit",
            Some(&json!({
                "shot_id": SAMPLE_SHOT1_ID,
                "explicit_user_confirmed": true
            })),
        )
    });
    let t1 = Instant::now();
    while comfy.st.lock().unwrap().posts <= posts_before {
        assert!(t1.elapsed().as_secs() < 10);
        thread::sleep(Duration::from_millis(5));
    }
    let (can_code, can_body) = http_req(web.port(), "POST", "/api/live-gpu/cancel", Some(&json!({})));
    assert_eq!(can_code, 200);
    assert_eq!(can_body["ok"], true);
    let (aborted_code, _) = h_cancel.join().unwrap();
    assert_ne!(aborted_code, 200);
    assert!(comfy.st.lock().unwrap().interrupts >= 1);

    // 6. Discard-active route requires explicit_user_confirmed=true and clears stuck uncertain record
    let active_path = ws.join(vcue_core::LIVE_GPU_ACTIVE_REL_PATH);
    fs::create_dir_all(active_path.parent().unwrap()).unwrap();
    fs::write(
        &active_path,
        json!({
            "prompt_id": "uncertain-web-1",
            "shot_id": SAMPLE_SHOT1_ID,
            "tier": "draft",
            "endpoint": comfy.url(),
            "started_at": "2026-12-28T00:00:00Z",
            "pid": 1,
            "submission_state": "submission_uncertain"
        })
        .to_string(),
    )
    .unwrap();
    let (d_refused, _) = http_req(
        web.port(),
        "POST",
        "/api/live-gpu/discard-active",
        Some(&json!({ "explicit_user_confirmed": false })),
    );
    assert_eq!(d_refused, 403);
    assert!(active_path.is_file());

    let (d_ok, d_body) = http_req(
        web.port(),
        "POST",
        "/api/live-gpu/discard-active",
        Some(&json!({ "explicit_user_confirmed": true })),
    );
    assert_eq!(d_ok, 200, "discard-active failed: {d_body}");
    assert_eq!(d_body["ok"], true);
    assert_eq!(d_body["discarded"], true);
    assert!(!active_path.is_file());

    web.shutdown();
}
