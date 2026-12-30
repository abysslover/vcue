//! End-to-end integration tests for `LiveComfyAdapter`, `LiveGpuOptInTicket`,
//! strict ComfyUI node validation, `/upload/image`, server-assigned `prompt_id`,
//! targeted `/queue` + `/interrupt` cancellation, fail-closed reserved GPU policy,
//! and production-strict `:18191` endpoint enforcement.
//!
//! NEVER contacts real `http://127.0.0.1:18191` — all tests bind ephemeral `127.0.0.1:0`.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use vcue_job::{
    validate_approved_live_endpoint, validate_approved_live_endpoint_strict,
    validate_downloaded_media, validate_no_reserved_gpu,
    validate_payload_no_forbidden_episode, ExpectedMediaKind, JobError, JobManager, JobRequest,
    JobWant, LiveCancelOutcome, LiveComfyAdapter, LiveComfySubmitRequest, LiveGpuOptInTicket,
    LiveGpuTimeouts, ModelCatalog, ModelStage, ResolvedEndpoint, DEFAULT_LIVE_GPU_MAX_WAIT_SECS,
    MODELS_V1_FILENAME, STANDARD_COMFYUI_NODES,
};
use vcue_model::{
    GpuRole, QualityTier, ENV_VCUE_GPU_POLICY_PATH, ENV_VCUE_RESERVED_GPUS,
};

fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

struct PolicyEnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_env: Option<String>,
    prev_path: Option<String>,
}

impl PolicyEnvGuard {
    fn set(reserved: Option<&str>, policy_path: Option<&Path>) -> Self {
        let lock = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let prev_env = std::env::var(ENV_VCUE_RESERVED_GPUS).ok();
        let prev_path = std::env::var(ENV_VCUE_GPU_POLICY_PATH).ok();
        match reserved {
            Some(v) => std::env::set_var(ENV_VCUE_RESERVED_GPUS, v),
            None => std::env::remove_var(ENV_VCUE_RESERVED_GPUS),
        }
        match policy_path {
            Some(p) => std::env::set_var(ENV_VCUE_GPU_POLICY_PATH, p),
            None => std::env::remove_var(ENV_VCUE_GPU_POLICY_PATH),
        }
        Self {
            _lock: lock,
            prev_env,
            prev_path,
        }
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
    }
}

fn temp_ws(tag: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(1);
    let n = SEQ.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "vcue_comfy_e2e_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn valid_png_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    push_png_chunk(&mut out, b"IHDR", &ihdr);
    push_png_chunk(&mut out, b"IEND", &[]);
    out
}

fn push_png_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    out.extend_from_slice(&0u32.to_be_bytes());
}

fn valid_wav_bytes() -> Vec<u8> {
    let data = [0u8; 32];
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36u32 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&16000u32.to_le_bytes());
    out.extend_from_slice(&32000u32.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    out
}

fn standard_still_workflow() -> Value {
    json!({
        "1": { "class_type": "CheckpointLoaderSimple", "inputs": { "ckpt_name": "base_model" } },
        "2": { "class_type": "CLIPTextEncode", "inputs": { "text": "sunrise", "clip": ["1", 1] } },
        "3": { "class_type": "CLIPTextEncode", "inputs": { "text": "", "clip": ["1", 1] } },
        "4": { "class_type": "EmptyLatentImage", "inputs": { "width": 64, "height": 64, "batch_size": 1 } },
        "6": { "class_type": "KSampler", "inputs": { "model": ["1", 0], "positive": ["2", 0], "negative": ["3", 0], "latent_image": ["4", 0], "seed": 1, "steps": 4, "cfg": 4.0, "sampler_name": "euler", "scheduler": "normal", "denoise": 1.0 } },
        "7": { "class_type": "VAEDecode", "inputs": { "samples": ["6", 0], "vae": ["1", 2] } },
        "8": { "class_type": "SaveImage", "inputs": { "images": ["7", 0], "filename_prefix": "out" } }
    })
}

#[derive(Default)]
struct StrictServerState {
    posts: Vec<(String, Value)>,
    uploads: Vec<String>,
    running: Vec<String>,
    pending: Vec<String>,
    deleted: Vec<String>,
    interrupt_bodies: Vec<String>,
    interrupt_count: usize,
    ready: bool,
    server_assigned_id: Option<String>,
    output_bytes: Vec<u8>,
    output_name: String,
    truncate_view: bool,
    history_by_id: BTreeMap<String, Value>,
}

struct StrictFakeServer {
    port: u16,
    state: Arc<Mutex<StrictServerState>>,
    stop: Arc<AtomicBool>,
}

impl StrictFakeServer {
    fn start(output_bytes: Vec<u8>, output_name: &str, ready: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert_ne!(port, 18191, "tests must NEVER bind real :18191");
        listener.set_nonblocking(true).unwrap();

        let state = Arc::new(Mutex::new(StrictServerState {
            ready,
            output_bytes,
            output_name: output_name.to_string(),
            ..Default::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let st_bg = Arc::clone(&state);
        let stop_bg = Arc::clone(&stop);

        thread::spawn(move || {
            while !stop_bg.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let st = Arc::clone(&st_bg);
                        thread::spawn(move || handle_conn(stream, st));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self { port, state, stop }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

impl Drop for StrictFakeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn send_resp(s: &mut TcpStream, code: u16, ct: &str, body: &[u8]) {
    let hdr = format!(
        "HTTP/1.1 {code} OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(hdr.as_bytes());
    let _ = s.write_all(body);
}

fn handle_conn(mut s: TcpStream, state: Arc<Mutex<StrictServerState>>) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = Vec::new();
    let mut tmp = [0u8; 8192];
    let he = loop {
        match s.read(&mut tmp) {
            Ok(0) => return,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            }
            Err(_) => return,
        }
    };
    let headers = String::from_utf8_lossy(&buf[..he]).into_owned();
    let cl: usize = headers
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buf.len() < he + cl {
        match s.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(_) => return,
        }
    }
    let body = &buf[he..(he + cl).min(buf.len())];
    let req_line = headers.lines().next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");

    let mut g = state.lock().unwrap();
    match (method, path) {
        ("POST", "/upload/image") => {
            let body_s = String::from_utf8_lossy(body);
            let fname = body_s
                .split("filename=\"")
                .nth(1)
                .and_then(|r| r.split('"').next())
                .unwrap_or("uploaded.png")
                .to_string();
            g.uploads.push(fname.clone());
            let resp = json!({ "name": fname, "subfolder": "", "type": "input" }).to_string();
            send_resp(&mut s, 200, "application/json", resp.as_bytes());
        }
        ("POST", "/prompt") => {
            let v: Value = serde_json::from_slice(body).unwrap_or(json!({}));
            if let Some(nodes) = v.get("prompt").and_then(Value::as_object) {
                for node in nodes.values() {
                    let ct = node.get("class_type").and_then(Value::as_str).unwrap_or("");
                    if !STANDARD_COMFYUI_NODES.contains(&ct) {
                        let err = json!({
                            "error": { "type": "missing_node_type", "message": format!("Node '{ct}' not found") }
                        })
                        .to_string();
                        send_resp(&mut s, 400, "application/json", err.as_bytes());
                        return;
                    }
                }
            }
            let client_id = v["prompt_id"].as_str().unwrap_or("p1").to_string();
            let actual_id = g.server_assigned_id.clone().unwrap_or(client_id);
            g.posts.push((actual_id.clone(), v));
            if !g.ready && !g.running.contains(&actual_id) && !g.pending.contains(&actual_id) {
                g.running.push(actual_id.clone());
            }
            let out_name = g.output_name.clone();
            g.history_by_id.insert(
                actual_id.clone(),
                json!({
                    "status": {
                        "status_str": "success",
                        "completed": true,
                        "messages": [
                            ["execution_start", { "prompt_id": actual_id, "timestamp": 1_735_400_000_000u64 }],
                            ["execution_success", { "prompt_id": actual_id, "timestamp": 1_735_400_003_750u64 }]
                        ]
                    },
                    "outputs": { "8": { "images": [{ "filename": out_name, "subfolder": "", "type": "output" }] } }
                }),
            );
            let resp = json!({ "prompt_id": actual_id, "number": 1, "node_errors": {} }).to_string();
            send_resp(&mut s, 200, "application/json", resp.as_bytes());
        }
        ("GET", "/queue") => {
            let running: Vec<Value> = g.running.iter().enumerate().map(|(i, id)| json!([i, id])).collect();
            let pending: Vec<Value> = g.pending.iter().enumerate().map(|(i, id)| json!([i, id])).collect();
            let resp = json!({ "queue_running": running, "queue_pending": pending }).to_string();
            send_resp(&mut s, 200, "application/json", resp.as_bytes());
        }
        ("POST", "/queue") => {
            let v: Value = serde_json::from_slice(body).unwrap_or(json!({}));
            if let Some(arr) = v.get("delete").and_then(Value::as_array) {
                for id in arr.iter().filter_map(Value::as_str) {
                    g.deleted.push(id.to_string());
                    g.pending.retain(|p| p != id);
                }
            }
            send_resp(&mut s, 200, "application/json", b"{}");
        }
        ("POST", "/interrupt") => {
            let bs = String::from_utf8_lossy(body).into_owned();
            g.interrupt_bodies.push(bs.clone());
            g.interrupt_count += 1;
            let v: Value = serde_json::from_str(&bs).unwrap_or(json!({}));
            if let Some(pid) = v.get("prompt_id").and_then(Value::as_str) {
                g.running.retain(|id| id != pid);
            } else {
                g.running.clear();
            }
            send_resp(&mut s, 200, "application/json", b"{}");
        }
        ("GET", p) if p.starts_with("/history/") => {
            let id = &p["/history/".len()..];
            let resp = if g.ready {
                if let Some(entry) = g.history_by_id.get(id) {
                    json!({ id: entry }).to_string()
                } else {
                    "{}".to_string()
                }
            } else {
                "{}".to_string()
            };
            send_resp(&mut s, 200, "application/json", resp.as_bytes());
        }
        ("GET", p) if p.starts_with("/view") => {
            let bytes = g.output_bytes.clone();
            if g.truncate_view {
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    bytes.len() + 64
                );
                let _ = s.write_all(hdr.as_bytes());
                let _ = s.write_all(&bytes[..bytes.len() / 2]);
            } else {
                send_resp(&mut s, 200, "application/octet-stream", &bytes);
            }
        }
        _ => send_resp(&mut s, 404, "application/json", b"{}"),
    }
}

#[test]
fn production_strict_endpoint_validator_enforces_policy_and_blocks_18191() {
    let ws = temp_ws("strict_ep");
    let missing_policy = ws.join("missing.json");

    // 1. Missing policy -> strict validator fails closed
    {
        let _g = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing_policy));
        assert!(validate_approved_live_endpoint_strict(
            "http://127.0.0.1:18200",
            "http://127.0.0.1:18200"
        )
        .is_err());
        // Under test-loopback with no policy approved_endpoint, non-18191 matching loopback works
        assert!(validate_approved_live_endpoint("http://127.0.0.1:42123", "http://127.0.0.1:42123").is_ok());
        assert!(validate_approved_live_endpoint("http://127.0.0.1:42124", "http://127.0.0.1:42123").is_err());
        // :18191 is PERMANENTLY blocked even under test-loopback!
        assert!(validate_approved_live_endpoint("http://127.0.0.1:18191", "http://127.0.0.1:18191").is_err());
    }

    // 2. Policy configuring :18191 is unconditionally refused
    let bad_18191_policy = ws.join("policy_18191.json");
    fs::write(
        &bad_18191_policy,
        r#"{"reserved_gpus":["reserved-node:gpu7"],"approved_endpoint":"http://127.0.0.1:18191"}"#,
    )
    .unwrap();
    {
        let _g = PolicyEnvGuard::set(None, Some(&bad_18191_policy));
        assert!(validate_approved_live_endpoint_strict(
            "http://127.0.0.1:18191",
            "http://127.0.0.1:18191"
        )
        .is_err());
        assert!(validate_approved_live_endpoint(
            "http://127.0.0.1:18191",
            "http://127.0.0.1:18191"
        )
        .is_err());
    }

    // 3. Policy configuring a single approved non-18191 loopback port permits ONLY that exact port
    let good_policy = ws.join("policy_good.json");
    fs::write(
        &good_policy,
        r#"{"reserved_gpus":["reserved-node:gpu7"],"approved_endpoint":"http://127.0.0.1:18200"}"#,
    )
    .unwrap();
    {
        let _g = PolicyEnvGuard::set(None, Some(&good_policy));
        assert_eq!(
            validate_approved_live_endpoint_strict(
                "http://127.0.0.1:18200",
                "http://127.0.0.1:18200"
            )
            .unwrap()
            .port,
            18200
        );
        // Under test-loopback when policy specifies approved_endpoint, mismatch is ALSO refused!
        assert!(validate_approved_live_endpoint(
            "http://127.0.0.1:42123",
            "http://127.0.0.1:42123"
        )
        .is_err());
        for bad in [
            "http://127.0.0.1:18191",
            "http://127.0.0.1:18192",
            "http://127.0.0.1:8188",
            "http://localhost:18200",
            "http://0.0.0.0:18200",
            "https://127.0.0.1:18200",
            "http://10.0.0.5:18200",
            "http://127.0.0.1:18200/api",
            "http://127.0.0.1:*",
        ] {
            assert!(
                validate_approved_live_endpoint_strict(bad, bad).is_err(),
                "production strict validator must reject '{bad}'"
            );
        }
    }
    assert_eq!(
        LiveGpuTimeouts::default().max_wait,
        Duration::from_secs(DEFAULT_LIVE_GPU_MAX_WAIT_SECS)
    );
}

#[test]
fn fail_closed_reserved_gpu_and_symlink_gen08_guards() {
    let ws = temp_ws("guards");
    let missing_policy = ws.join("no_policy.json");

    // 1. Fail-closed when both env and local policy file are absent
    {
        let _g = PolicyEnvGuard::set(None, Some(&missing_policy));
        assert!(validate_no_reserved_gpu("local_a6000", 0, "local_a6000:gpu0", GpuRole::General).is_err());
    }
    // 2. With local policy configured, reserved hosts rejected case-insensitively, allowed host passes
    {
        let _g = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing_policy));
        assert!(validate_no_reserved_gpu("reserved-node", 7, "reserved-node:gpu7", GpuRole::General).is_err());
        assert!(validate_no_reserved_gpu("RESERVED-NODE", 7, "RESERVED-NODE:7", GpuRole::General).is_err());
        assert!(validate_no_reserved_gpu("reserved-llm", 7, "reserved-llm:gpu7", GpuRole::General).is_err());
        assert!(validate_no_reserved_gpu("local_a6000", 0, "local_a6000:gpu0", GpuRole::ReservedLlm).is_err());
        assert!(validate_no_reserved_gpu("local_a6000", 0, "local_a6000:gpu0", GpuRole::General).is_ok());
    }

    // 3. Symlink into gen_08 caught via canonicalize + final JSON payload re-scan
    let gen08_dir = ws.join("gen_08");
    fs::create_dir_all(&gen08_dir).unwrap();
    let secret_file = gen08_dir.join("clip.png");
    fs::write(&secret_file, valid_png_bytes(16, 16)).unwrap();
    #[cfg(unix)]
    {
        let alias = ws.join("clean_alias.png");
        std::os::unix::fs::symlink(&secret_file, &alias).unwrap();
        assert!(
            vcue_job::validate_no_forbidden_episode("ch_gen09", "Ch09", &[alias.as_path()], &[])
                .is_err()
        );
    }
    assert!(validate_payload_no_forbidden_episode(r#"{"1":{"text":"use gen-08 ref"}}"#).is_err());
    assert!(validate_payload_no_forbidden_episode(r#"{"1":{"text":"use gen09 ref"}}"#).is_ok());
}

#[test]
fn strict_node_validation_upload_image_server_id_and_truncated_download() {
    let ws = temp_ws("adapter_e2e");
    let missing_policy = ws.join("missing.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing_policy));

    let png = valid_png_bytes(64, 64);
    let srv = StrictFakeServer::start(png.clone(), "frame.png", true);
    srv.state.lock().unwrap().server_assigned_id = Some("server-assigned-42".to_string());

    // Upload image via pure-std multipart/form-data
    let local_png = ws.join("guide.png");
    fs::write(&local_png, &png).unwrap();
    let cancel = AtomicBool::new(false);
    let uploaded = LiveComfyAdapter::upload_image(
        &srv.url(),
        &srv.url(),
        &local_png,
        "guide_abc1234567.png",
        "image/png",
        LiveGpuTimeouts::default(),
        &cancel,
    )
    .expect("upload_image must succeed");
    assert_eq!(uploaded.name, "guide_abc1234567.png");
    assert_eq!(srv.state.lock().unwrap().uploads, vec!["guide_abc1234567.png"]);

    // Reject unknown fake node via strict server HTTP 400
    let mut bad_req = LiveComfySubmitRequest {
        endpoint_url: srv.url(),
        approved_endpoint: srv.url(),
        allow_live_gpu: true,
        explicit_user_confirmed: true,
        target_node_id: "local_a6000".into(),
        target_gpu_index: 0,
        target_gpu_role: GpuRole::General,
        episode_or_chapter_id: "ch_gen09".into(),
        project_title: "Genesis Ch09".into(),
        workspace_path: ws.clone(),
        guidance_path: None,
        extra_paths: vec![],
        extra_tags: vec![],
        prompt_id: "client-id-1".into(),
        workflow: json!({ "5": { "class_type": "VcueInputBindings", "inputs": {} } }),
        expected_media: ExpectedMediaKind::Png,
        timeouts: LiveGpuTimeouts {
            connect_timeout: Duration::from_secs(2),
            read_timeout: Duration::from_secs(3),
            poll_interval: Duration::from_millis(10),
            max_wait: Duration::from_secs(5),
        },
    };
    let err = LiveComfyAdapter::execute_single(&bad_req, &cancel).unwrap_err();
    assert!(err.to_string().contains("400") && err.to_string().contains("missing_node_type"));

    // Valid standard ComfyUI nodes succeed and track server-assigned prompt_id
    bad_req.workflow = standard_still_workflow();
    let out = LiveComfyAdapter::execute_single(&bad_req, &cancel).expect("standard workflow ok");
    assert_eq!(out.prompt_id, "server-assigned-42");
    assert_eq!(out.verified.width, 64);
    assert_eq!(out.verified.height, 64);

    // Truncated download is strictly rejected
    srv.state.lock().unwrap().truncate_view = true;
    assert!(LiveComfyAdapter::execute_single(&bad_req, &cancel).is_err());

    // Media validator checks WAV & PNG integrity
    assert!(validate_downloaded_media(&valid_wav_bytes(), ExpectedMediaKind::Wav).is_ok());
    assert!(validate_downloaded_media(b"not-a-wav", ExpectedMediaKind::Wav).is_err());
}

#[test]
fn targeted_cancel_deletes_pending_without_interrupting_other_running_job() {
    let ws = temp_ws("targeted_cancel");
    let missing_policy = ws.join("missing.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing_policy));
    let srv = StrictFakeServer::start(valid_png_bytes(32, 32), "o.png", false);
    {
        let mut g = srv.state.lock().unwrap();
        g.running.push("foreign-running-job".to_string());
        g.pending.push("our-pending-job".to_string());
    }
    let to = LiveGpuTimeouts::default();

    // 1. Pending job deleted via POST /queue; NEVER calls POST /interrupt while foreign job runs!
    let outcome = LiveComfyAdapter::cancel_prompt_targeted(&srv.url(), &srv.url(), "our-pending-job", to)
        .expect("cancel pending");
    assert_eq!(outcome, LiveCancelOutcome::DeletedFromPending);
    {
        let g = srv.state.lock().unwrap();
        assert_eq!(g.deleted, vec!["our-pending-job"]);
        assert_eq!(g.interrupt_count, 0, "must NOT interrupt foreign running job");
    }

    // 2. Job absent from queue: NEVER calls POST /interrupt while foreign job runs!
    let outcome2 = LiveComfyAdapter::cancel_prompt_targeted(&srv.url(), &srv.url(), "unknown-job", to)
        .expect("cancel unknown");
    assert_eq!(outcome2, LiveCancelOutcome::NotInQueue);
    assert_eq!(srv.state.lock().unwrap().interrupt_count, 0);

    // 3. Only when OUR prompt_id is in queue_running does cancel call POST /interrupt with {"prompt_id": ...}!
    let outcome3 =
        LiveComfyAdapter::cancel_prompt_targeted(&srv.url(), &srv.url(), "foreign-running-job", to)
            .expect("cancel running");
    assert_eq!(outcome3, LiveCancelOutcome::InterruptedRunning);
    {
        let g = srv.state.lock().unwrap();
        assert_eq!(g.interrupt_count, 1);
        let parsed_body: Value = serde_json::from_str(&g.interrupt_bodies[0]).unwrap();
        assert_eq!(parsed_body["prompt_id"], "foreign-running-job");
    }
}

#[test]
fn single_use_ticket_bound_to_shot_stage_tier_blocks_reuse_and_other_shots() {
    let ws = temp_ws("ticket_bound");
    let missing_policy = ws.join("missing.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing_policy));

    let mut cat = ModelCatalog::default_pre_gpu();
    cat.allow_live_gpu = true;
    cat.save_atomic(ws.join(MODELS_V1_FILENAME)).unwrap();

    let srv = StrictFakeServer::start(valid_png_bytes(32, 32), "o.png", true);
    let ep = ResolvedEndpoint {
        node_id: "local_a6000".into(),
        gpu_index: 0,
        gpu_key: "local_a6000:gpu0".into(),
        role: GpuRole::General,
        url: srv.url(),
        via: "direct".into(),
    };

    let mut ticket = LiveGpuOptInTicket::for_shot(
        "ch_gen09",
        "Genesis Ch09",
        "only_shot_A",
        ModelStage::VideoShot,
        QualityTier::Draft,
    );
    ticket.approved_endpoint = srv.url();
    ticket.allow_live_gpu = true;
    ticket.explicit_user_confirmed = true;
    let ticket_clone_same_id = ticket.clone();

    let mgr = JobManager::new(&ws, ep.clone())
        .unwrap()
        .with_allow_live_gpu(true)
        .with_single_live_gpu_ticket(ticket);

    // Wrong shots (shot_B, shot_C, shot_D) MUST be refused without consuming or posting
    for wrong_seg in ["shot_B", "shot_C", "shot_D"] {
        let mut req = JobRequest::new(
            JobWant {
                kind: "video".into(),
                segment_id: wrong_seg.into(),
                size: [480, 272],
                frames: 24,
                mode: "draft".into(),
                seed: 1,
            },
            standard_still_workflow(),
        );
        req.max_tries = 1;
        let err = mgr.submit_all(&[req]).unwrap_err();
        assert!(matches!(err, JobError::ServerRefused(_)));
    }
    assert_eq!(srv.state.lock().unwrap().posts.len(), 0);

    // Wrong tier/kind refused
    let mut wrong_tier = JobRequest::new(
        JobWant {
            kind: "video".into(),
            segment_id: "only_shot_A".into(),
            size: [1280, 720],
            frames: 24,
            mode: "highlight".into(),
            seed: 1,
        },
        standard_still_workflow(),
    );
    wrong_tier.max_tries = 1;
    assert!(mgr.submit_all(&[wrong_tier]).is_err());
    assert_eq!(srv.state.lock().unwrap().posts.len(), 0);

    // Exact matching shot+stage+tier succeeds ONCE
    let mut good = JobRequest::new(
        JobWant {
            kind: "video".into(),
            segment_id: "only_shot_A".into(),
            size: [480, 272],
            frames: 24,
            mode: "draft".into(),
            seed: 7,
        },
        standard_still_workflow(),
    );
    good.max_tries = 1;
    let rep = mgr.submit_all(&[good.clone()]).expect("single bound submit ok");
    assert_eq!(rep.submitted, 1);
    assert_eq!(srv.state.lock().unwrap().posts.len(), 1);

    // Reusing the SAME manager OR a fresh manager with the cloned ticket_id MUST be refused!
    assert!(mgr.submit_all(&[good.clone()]).is_err());
    let mgr2 = JobManager::new(&ws, ep)
        .unwrap()
        .with_allow_live_gpu(true)
        .with_single_live_gpu_ticket(ticket_clone_same_id);
    assert!(mgr2.submit_all(&[good]).is_err());
    assert_eq!(srv.state.lock().unwrap().posts.len(), 1);

    // Wait briefly to ensure no extra async posts
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_millis(20) {
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(srv.state.lock().unwrap().posts.len(), 1);
}
