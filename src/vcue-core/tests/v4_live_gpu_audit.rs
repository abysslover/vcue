//! Audit tests for `submit_single_live_gpu_job`, CLI `live-gpu-shot`, atomic failure safety,
//! default `allow_live_gpu=false`, and `VCUE_LIVE_GPU_MAX_WAIT_SECS` configuration.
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
use std::time::Duration;
use vcue_core::v4_sample::*;
use vcue_core::*;
use vcue_job::*;
use vcue_model::*;
use vcue_splice::*;

fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

struct EnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_res: Option<String>,
    prev_pol: Option<String>,
    prev_wait: Option<String>,
    prev_tmp: Option<String>,
}

impl EnvGuard {
    fn set(reserved: Option<&str>, policy_path: Option<&Path>, max_wait: Option<&str>) -> Self {
        let lock = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let prev_res = std::env::var(ENV_VCUE_RESERVED_GPUS).ok();
        let prev_pol = std::env::var(ENV_VCUE_GPU_POLICY_PATH).ok();
        let prev_wait = std::env::var(ENV_VCUE_LIVE_GPU_MAX_WAIT_SECS).ok();
        let prev_tmp = std::env::var("TMPDIR").ok();
        let td = std::env::temp_dir().join(format!("vcue_t_audit_{}", std::process::id()));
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
        match max_wait {
            Some(v) => std::env::set_var(ENV_VCUE_LIVE_GPU_MAX_WAIT_SECS, v),
            None => std::env::remove_var(ENV_VCUE_LIVE_GPU_MAX_WAIT_SECS),
        }
        Self { _lock: lock, prev_res, prev_pol, prev_wait, prev_tmp }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.prev_res {
            Some(v) => std::env::set_var(ENV_VCUE_RESERVED_GPUS, v),
            None => std::env::remove_var(ENV_VCUE_RESERVED_GPUS),
        }
        match &self.prev_pol {
            Some(v) => std::env::set_var(ENV_VCUE_GPU_POLICY_PATH, v),
            None => std::env::remove_var(ENV_VCUE_GPU_POLICY_PATH),
        }
        match &self.prev_wait {
            Some(v) => std::env::set_var(ENV_VCUE_LIVE_GPU_MAX_WAIT_SECS, v),
            None => std::env::remove_var(ENV_VCUE_LIVE_GPU_MAX_WAIT_SECS),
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
        "vcue_live_audit_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

#[derive(Clone, Copy)]
enum FaultMode {
    Ok,
    Http400OnPrompt,
    Http500OnPrompt,
    CorruptMp4,
    DisconnectOnView,
}

struct AuditServer {
    port: u16,
    mode: Arc<Mutex<FaultMode>>,
    posts: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
}

impl AuditServer {
    fn start(frames: u32, mode: FaultMode) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert_ne!(port, 18191);
        l.set_nonblocking(true).unwrap();

        let d = temp_ws("audit_mp4");
        let p = d.join("o.mp4");
        synthesize_shot_mp4(
            &p,
            &SynthVisualSpec::new(
                SAMPLE_WIDTH,
                SAMPLE_HEIGHT,
                SAMPLE_FPS,
                frames,
                19,
                SynthTierStyle::Draft,
                "audit".to_string(),
            ),
        )
        .unwrap();
        let mp4 = Arc::new(fs::read(&p).unwrap());
        let mode_arc = Arc::new(Mutex::new(mode));
        let posts = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (m2, p2, s2) = (Arc::clone(&mode_arc), Arc::clone(&posts), Arc::clone(&stop));

        thread::spawn(move || {
            while !s2.load(Ordering::SeqCst) {
                match l.accept() {
                    Ok((mut c, _)) => {
                        let (mp4, mode_arc, posts) = (Arc::clone(&mp4), Arc::clone(&m2), Arc::clone(&p2));
                        thread::spawn(move || {
                            let _ = c.set_read_timeout(Some(Duration::from_secs(3)));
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
                            let cur_mode = *mode_arc.lock().unwrap();
                            let send = |s: &mut TcpStream, code: u16, ct: &str, b: &[u8]| {
                                let _ = s.write_all(
                                    format!("HTTP/1.1 {code} X\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len()).as_bytes()
                                );
                                let _ = s.write_all(b);
                            };
                            if line.starts_with("POST /upload/image") {
                                send(&mut c, 200, "application/json", br#"{"name":"up.png","subfolder":"","type":"input"}"#);
                            } else if line.starts_with("POST /prompt") {
                                posts.fetch_add(1, Ordering::SeqCst);
                                if matches!(cur_mode, FaultMode::Http400OnPrompt) {
                                    send(&mut c, 400, "application/json", br#"{"error":"bad_prompt"}"#);
                                    return;
                                }
                                if matches!(cur_mode, FaultMode::Http500OnPrompt) {
                                    send(&mut c, 500, "application/json", br#"{"error":"boom"}"#);
                                    return;
                                }
                                let v: Value = serde_json::from_slice(body).unwrap_or(json!({}));
                                for node in v["prompt"].as_object().unwrap().values() {
                                    assert!(STANDARD_COMFYUI_NODES.contains(&node["class_type"].as_str().unwrap_or("")));
                                }
                                let id = v["prompt_id"].as_str().unwrap_or("id");
                                send(&mut c, 200, "application/json", json!({"prompt_id": id}).to_string().as_bytes());
                            } else if line.starts_with("GET /history/") {
                                let id = &line.split_whitespace().nth(1).unwrap()["/history/".len()..];
                                let r = json!({ id: { "status": { "status_str": "success", "completed": true, "messages": [["execution_start", {"prompt_id": id, "timestamp": 1_735_400_000_000u64}], ["execution_success", {"prompt_id": id, "timestamp": 1_735_400_012_000u64}]] }, "outputs": { "9": { "videos": [{ "filename": "o.mp4", "subfolder": "", "type": "output" }] } } } }).to_string();
                                send(&mut c, 200, "application/json", r.as_bytes());
                            } else if line.starts_with("GET /view") {
                                match cur_mode {
                                    FaultMode::DisconnectOnView => return,
                                    FaultMode::CorruptMp4 => send(&mut c, 200, "video/mp4", b"not-an-mp4-payload"),
                                    _ => send(&mut c, 200, "video/mp4", &mp4),
                                }
                            } else {
                                send(&mut c, 200, "application/json", br#"{"queue_running":[],"queue_pending":[]}"#);
                            }
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        });
        Self { port, mode: mode_arc, posts, stop }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

impl Drop for AuditServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

#[test]
fn atomic_failure_safety_leaves_workspace_files_byte_identical() {
    let d = temp_ws("atomic_fail");
    create_gen09_sample_project(&d).unwrap();
    let missing = d.join("missing.json");
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&missing), None);

    // Default allow_live_gpu=false refuses before any socket open
    let srv = AuditServer::start(SAMPLE_SHOT1_FRAMES, FaultMode::Ok);
    let mut req = SingleLiveGpuJobRequest::draft_shot(SAMPLE_SHOT1_ID)
        .with_explicit_user_click()
        .with_approved_endpoint(srv.url());
    assert!(submit_single_live_gpu_job(&d, &req, Arc::new(AtomicBool::new(false))).is_err());
    assert_eq!(srv.posts.load(Ordering::SeqCst), 0);

    // Enable allow_live_gpu=true, then test HTTP 400, HTTP 500, corrupt MP4, and disconnect
    let mut cat = ModelCatalog::default_pre_gpu();
    cat.allow_live_gpu = true;
    cat.save_atomic(d.join(MODELS_V1_FILENAME)).unwrap();

    let proj_before = fs::read(d.join(PROJECT_V4_FILENAME)).unwrap();
    let hist_before = fs::read(d.join(HISTORY_V4_FILENAME)).unwrap();

    for (mode, expect_active_kept) in [
        (FaultMode::Http400OnPrompt, false),
        (FaultMode::CorruptMp4, false),
        (FaultMode::Http500OnPrompt, true),
    ] {
        *srv.mode.lock().unwrap() = mode;
        let err = submit_single_live_gpu_job(&d, &req, Arc::new(AtomicBool::new(false))).unwrap_err();
        assert!(!err.is_empty());
        assert_eq!(fs::read(d.join(PROJECT_V4_FILENAME)).unwrap(), proj_before);
        assert_eq!(fs::read(d.join(HISTORY_V4_FILENAME)).unwrap(), hist_before);
        assert_eq!(
            inspect_active_live_gpu_job(&d).unwrap().is_some(),
            expect_active_kept,
            "unexpected active-job persistence state for fault mode"
        );
    }

    // Separate workspace for DisconnectOnView: preserves active job and leaves project byte-identical
    let d_disc = temp_ws("atomic_fail_disc");
    create_gen09_sample_project(&d_disc).unwrap();
    cat.save_atomic(d_disc.join(MODELS_V1_FILENAME)).unwrap();
    let disc_proj_before = fs::read(d_disc.join(PROJECT_V4_FILENAME)).unwrap();
    let disc_hist_before = fs::read(d_disc.join(HISTORY_V4_FILENAME)).unwrap();
    *srv.mode.lock().unwrap() = FaultMode::DisconnectOnView;
    let err = submit_single_live_gpu_job(&d_disc, &req, Arc::new(AtomicBool::new(false))).unwrap_err();
    assert!(!err.is_empty());
    assert_eq!(fs::read(d_disc.join(PROJECT_V4_FILENAME)).unwrap(), disc_proj_before);
    assert_eq!(fs::read(d_disc.join(HISTORY_V4_FILENAME)).unwrap(), disc_hist_before);
    assert!(inspect_active_live_gpu_job(&d_disc).unwrap().is_some());

    // Unconfirmed user click is ALWAYS refused
    req.explicit_user_confirmed = false;
    *srv.mode.lock().unwrap() = FaultMode::Ok;
    assert!(submit_single_live_gpu_job(&d, &req, Arc::new(AtomicBool::new(false))).is_err());
}

#[test]
fn cli_live_gpu_shot_enforces_confirmation_catalog_policy_and_executes_single_shot() {
    let d = temp_ws("cli_live");
    create_gen09_sample_project(&d).unwrap();
    let missing = d.join("missing.json");
    let srv = AuditServer::start(SAMPLE_SHOT1_FRAMES, FaultMode::Ok);

    // 1. Registered in command registry
    assert!(find_command("live-gpu-shot").is_some());

    // 2. Refused without --confirm-single-click
    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(d.clone()),
    };
    {
        let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&missing), Some("2400"));
        assert_eq!(LiveGpuTimeouts::from_env().max_wait, Duration::from_secs(2400));

        let res_no_confirm = dispatch(
            "live-gpu-shot",
            &json!({ "shot": SAMPLE_SHOT1_ID, "endpoint": srv.url() }),
            &opts,
        );
        assert!(!res_no_confirm.ok);
        assert!(res_no_confirm.human_text.contains("confirm-single-click"));

        // 3. Refused when allow_live_gpu=false
        let res_locked = dispatch(
            "live-gpu-shot",
            &json!({ "shot": SAMPLE_SHOT1_ID, "confirm_single_click": true, "endpoint": srv.url() }),
            &opts,
        );
        assert!(!res_locked.ok);
        assert!(res_locked.human_text.contains("allow_live_gpu"));
    }

    // 4. Enable allow_live_gpu=true -> refused without reserved GPU policy (fail-closed)
    let mut cat = ModelCatalog::default_pre_gpu();
    cat.allow_live_gpu = true;
    cat.save_atomic(d.join(MODELS_V1_FILENAME)).unwrap();
    {
        let _env = EnvGuard::set(None, Some(&missing), None);
        let res_no_pol = dispatch(
            "live-gpu-shot",
            &json!({ "shot": SAMPLE_SHOT1_ID, "confirm_single_click": true, "endpoint": srv.url() }),
            &opts,
        );
        assert!(!res_no_pol.ok);
        assert!(res_no_pol.human_text.contains("fail-closed"));
    }

    // 5. With policy + allow_live_gpu=true + --confirm-single-click -> succeeds once!
    {
        let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&missing), None);
        let res_ok = dispatch(
            "live-gpu-shot",
            &json!({
                "shot": SAMPLE_SHOT1_ID,
                "tier": "draft",
                "max_wait_secs": 30,
                "confirm_single_click": true,
                "endpoint": srv.url()
            }),
            &opts,
        );
        assert!(res_ok.ok, "CLI live-gpu-shot failed: {}", res_ok.human_text);
        assert_eq!(res_ok.data["status"], "ok");
        assert_eq!(srv.posts.load(Ordering::SeqCst), 1);
    }
}
