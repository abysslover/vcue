//! R30 regression tests covering all 4 P1 fixes and 3 P2 fixes for 3b (local GPU & multi-machine queue).
//!
//! NEVER connects to real `http://127.0.0.1:18191`! All `:18191` policy/node-binding checks use
//! pure validation and `--dry-run` (0 sockets), and all live scheduler/failover/dependency/claim
//! tests bind ephemeral `127.0.0.1:0` fake ComfyUI servers (`assert_ne!(port, 18191)`).

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use vcue_core::v4_sample::*;
use vcue_core::*;
use vcue_job::*;
use vcue_model::*;

fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

struct EnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev: [(String, Option<String>); 3],
}

impl EnvGuard {
    fn set(reserved: Option<&str>, policy_path: Option<&Path>, tmpdir: Option<&Path>) -> Self {
        let lock = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let prev = [
            (ENV_VCUE_RESERVED_GPUS.into(), std::env::var(ENV_VCUE_RESERVED_GPUS).ok()),
            (ENV_VCUE_GPU_POLICY_PATH.into(), std::env::var(ENV_VCUE_GPU_POLICY_PATH).ok()),
            ("TMPDIR".into(), std::env::var("TMPDIR").ok()),
        ];
        match reserved {
            Some(v) => std::env::set_var(ENV_VCUE_RESERVED_GPUS, v),
            None => std::env::remove_var(ENV_VCUE_RESERVED_GPUS),
        }
        match policy_path {
            Some(p) => std::env::set_var(ENV_VCUE_GPU_POLICY_PATH, p),
            None => std::env::remove_var(ENV_VCUE_GPU_POLICY_PATH),
        }
        match tmpdir {
            Some(d) => {
                let _ = fs::create_dir_all(d);
                std::env::set_var("TMPDIR", d);
            }
            None => std::env::remove_var("TMPDIR"),
        }
        Self { _lock: lock, prev }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (k, v) in &self.prev {
            match v {
                Some(s) => std::env::set_var(k, s),
                None => std::env::remove_var(k),
            }
        }
    }
}

fn temp_ws(tag: &str) -> PathBuf {
    static BASE: OnceLock<PathBuf> = OnceLock::new();
    static N: AtomicUsize = AtomicUsize::new(1);
    let base = {
        let _g = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        BASE.get_or_init(std::env::temp_dir).clone()
    };
    let d = base.join(format!("vcue_r30_{tag}_{}_{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn minimal_png(rgb: [u8; 3]) -> Vec<u8> {
    let raw = [0u8, rgb[0], rgb[1], rgb[2]];
    let mut zlib = vec![0x78, 0x01, 0x01, 4, 0, 0xfb, 0xff];
    zlib.extend_from_slice(&raw);
    let (mut s1, mut s2) = (1u32, 0u32);
    for b in raw {
        s1 = (s1 + b as u32) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    zlib.extend_from_slice(&((s2 << 16) | s1).to_be_bytes());
    let chunk = |tag: &[u8; 4], data: &[u8]| -> Vec<u8> {
        let mut out = (data.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(tag);
        out.extend_from_slice(data);
        let mut crc: u32 = 0xffff_ffff;
        for &b in tag.iter().chain(data.iter()) {
            crc ^= b as u32;
            for _ in 0..8 {
                crc = if (crc & 1) != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
            }
        }
        out.extend_from_slice(&(!crc).to_be_bytes());
        out
    };
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend_from_slice(&chunk(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0]));
    png.extend_from_slice(&chunk(b"IDAT", &zlib));
    png.extend_from_slice(&chunk(b"IEND", &[]));
    png
}

fn minimal_mp4(ws: &Path) -> Vec<u8> {
    let p = ws.join("_tmp_fake_film.mp4");
    let st = Command::new("ffmpeg")
        .args(["-y", "-v", "error", "-f", "lavfi", "-i", "color=c=blue:s=64x64:r=24:d=0.5", "-c:v", "libx264", "-pix_fmt", "yuv420p"])
        .arg(&p)
        .status()
        .expect("run ffmpeg");
    assert!(st.success(), "ffmpeg failed");
    let bytes = fs::read(&p).unwrap();
    let _ = fs::remove_file(&p);
    bytes
}

fn invoke_cli(args: &[&str]) -> CommandOutcome {
    let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
    vcue_core::commands::run_cli_outcome(&owned)
}

fn write_cluster(ws: &Path, local_allow: bool, gpu1_allow: bool) {
    let c = json!({
        "schema": SCHEMA_CLUSTER, "default_node": "gpu1",
        "nodes": [
            { "id": "local_a6000", "host": "127.0.0.1", "via": "direct", "allow": local_allow,
              "gpus": [{"index": 0, "name": "RTX A6000", "vram_gb": 48, "role": "general", "allow": local_allow, "port": 18191}] },
            { "id": "gpu1", "host": "127.0.0.1", "via": "ssh_tunnel", "allow": gpu1_allow,
              "gpus": [{"index": 0, "name": "H100", "vram_gb": 80, "role": "general", "allow": gpu1_allow, "port": 28194}] }
        ],
        "never_gpus": ["reserved-llm:gpu7"]
    });
    fs::write(ws.join("vcue_cluster.json"), c.to_string()).unwrap();
}

fn setup_workspace(tag: &str, local_allow: bool, gpu1_allow: bool) -> (PathBuf, PathBuf) {
    let ws = temp_ws(tag);
    create_gen09_sample_project(&ws).unwrap();
    let (mut proj, hist) = v4_workflow::load_v4_workspace(&ws).unwrap();
    proj.shot_mut(SAMPLE_SHOT1_ID).unwrap().duration_frames = 73;
    v4_workflow::save_v4_workspace_pair(&ws, &proj, &hist).unwrap();
    let mut cat = ModelCatalog::default_pre_gpu();
    cat.allow_live_gpu = true;
    cat.save_atomic(ws.join(MODELS_V1_FILENAME)).unwrap();
    write_cluster(&ws, local_allow, gpu1_allow);
    fs::create_dir_all(ws.join("pose")).unwrap();
    let src = ws.join("pose/src.png");
    fs::write(&src, minimal_png([10, 20, 30])).unwrap();
    (ws, src)
}

struct FakeState {
    delay: Duration,
    png: Vec<u8>,
    mp4: Vec<u8>,
    fail_all_posts: bool,
    submitted_seeds: Vec<u64>,
    jobs: BTreeMap<String, (Instant, bool)>,
}

struct FakeServer {
    port: u16,
    st: Arc<Mutex<FakeState>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl FakeServer {
    fn start(delay: Duration, fail_all_posts: bool, png: Vec<u8>, mp4: Vec<u8>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert_ne!(port, 18191);
        listener.set_nonblocking(true).unwrap();
        let st = Arc::new(Mutex::new(FakeState {
            delay, png, mp4, fail_all_posts, submitted_seeds: Vec::new(), jobs: BTreeMap::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (st_t, stop_t) = (Arc::clone(&st), Arc::clone(&stop));
        let handle = thread::spawn(move || {
            while !stop_t.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => handle_http(stream, &st_t),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        });
        Self { port, st, stop, handle: Some(handle) }
    }
    fn url(&self) -> String { format!("http://127.0.0.1:{}", self.port) }
    fn seeds(&self) -> Vec<u64> { self.st.lock().unwrap().submitted_seeds.clone() }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() { let _ = h.join(); }
    }
}

fn read_http_req(stream: &mut TcpStream) -> Option<(String, String, Vec<u8>)> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let (mut buf, mut tmp, mut header_end, mut content_len) = (Vec::new(), [0u8; 4096], None, 0usize);
    loop {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 { break; }
        buf.extend_from_slice(&tmp[..n]);
        if header_end.is_none() {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                header_end = Some(pos + 4);
                for line in String::from_utf8_lossy(&buf[..pos]).lines().skip(1) {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
            }
        }
        if let Some(he) = header_end {
            if buf.len() >= he + content_len { break; }
        }
    }
    let he = header_end?;
    let head = String::from_utf8_lossy(&buf[..he - 4]).to_string();
    let mut parts = head.lines().next()?.split_whitespace();
    Some((parts.next()?.to_string(), parts.next()?.to_string(), buf[he..buf.len().min(he + content_len)].to_vec()))
}

fn write_http(stream: &mut TcpStream, code: u16, ctype: &str, body: &[u8]) {
    let reason = if code == 200 { "OK" } else { "ERROR" };
    let head = format!("HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn handle_http(mut stream: TcpStream, st: &Arc<Mutex<FakeState>>) {
    let Some((method, target, body)) = read_http_req(&mut stream) else { return; };
    if method == "POST" && target == "/upload/image" {
        write_http(&mut stream, 200, "application/json", br#"{"name":"up.png","subfolder":"","type":"input"}"#);
        return;
    }
    if method == "POST" && target == "/prompt" {
        let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let pid = v.get("prompt_id").and_then(Value::as_str).unwrap_or("p1").to_string();
        let pstr = v.get("prompt").map(|p| p.to_string()).unwrap_or_default();
        let is_film = pstr.contains("SaveVideo") || pstr.contains("VHS_VideoCombine");
        let seed = v.get("prompt").and_then(Value::as_object).and_then(|m| {
            m.values().find_map(|n| n.get("inputs").and_then(|i| i.get("seed").or_else(|| i.get("noise_seed"))).and_then(Value::as_u64))
        }).unwrap_or(0);
        {
            let mut g = st.lock().unwrap();
            g.submitted_seeds.push(seed);
            g.jobs.insert(pid.clone(), (Instant::now(), is_film));
        }
        write_http(&mut stream, 200, "application/json", json!({ "prompt_id": pid }).to_string().as_bytes());
        return;
    }
    if method == "GET" && target == "/queue" {
        let g = st.lock().unwrap();
        let running: Vec<Value> = g.jobs.iter().filter(|(_, (t0, _))| t0.elapsed() < g.delay).map(|(pid, _)| json!([0, pid])).collect();
        write_http(&mut stream, 200, "application/json", json!({ "queue_running": running, "queue_pending": [] }).to_string().as_bytes());
        return;
    }
    if method == "GET" && target.starts_with("/history/") {
        let pid = target.trim_start_matches("/history/");
        let g = st.lock().unwrap();
        let resp = match g.jobs.get(pid) {
            Some((t0, _)) if t0.elapsed() >= g.delay && g.fail_all_posts => json!({ pid: {
                "status": { "status_str": "error", "completed": false, "messages": [
                    ["execution_start", {"prompt_id": pid, "timestamp": 1000}],
                    ["execution_error", {"prompt_id": pid, "exception_message": "OOM", "timestamp": 1100}]
                ]},
                "outputs": {}
            }}).to_string(),
            Some((t0, is_film)) if t0.elapsed() >= g.delay => {
                let (fname, key) = if *is_film { ("out.mp4", "videos") } else { ("out.png", "images") };
                json!({ pid: {
                    "status": { "status_str": "success", "completed": true, "messages": [
                        ["execution_start", {"prompt_id": pid, "timestamp": 1000}],
                        ["execution_success", {"prompt_id": pid, "timestamp": 1500}]
                    ]},
                    "outputs": { "9": { key: [{"filename": fname, "subfolder": "", "type": "output"}] } }
                }}).to_string()
            }
            _ => "{}".to_string(),
        };
        write_http(&mut stream, 200, "application/json", resp.as_bytes());
        return;
    }
    if method == "GET" && target.starts_with("/view") {
        let g = st.lock().unwrap();
        if target.contains("out.mp4") { write_http(&mut stream, 200, "video/mp4", &g.mp4); }
        else { write_http(&mut stream, 200, "image/png", &g.png); }
        return;
    }
    write_http(&mut stream, 404, "text/plain", b"not found");
}

fn still_job(out: &str, src: &Path, seed: u64) -> RenderBatchJob {
    RenderBatchJob {
        out: out.to_string(), make: "still".to_string(),
        args: json!({"prompt": "a quiet field", "images": [src.display().to_string()], "seed": seed}),
        shot_id: None, tier: None, select: true,
    }
}

fn make_cfg(machine: &str, node: &str, endpoint: &str, budget: f64) -> RenderBatchQueueConfig {
    let mut cfg = RenderBatchQueueConfig::default().with_approved_endpoint(endpoint);
    cfg.machine_name = machine.to_string();
    cfg.target_node_id = node.to_string();
    cfg.portion_budget_secs = budget;
    cfg.portion_release_pause_ms = 10;
    cfg.retry_delay_ms = 10;
    cfg.timeouts = LiveGpuTimeouts {
        connect_timeout: Duration::from_secs(2), read_timeout: Duration::from_secs(5),
        poll_interval: Duration::from_millis(20), max_wait: Duration::from_secs(10),
    };
    cfg
}

fn write_fake_ckpt(path: &Path, out: &str, endpoint: &str, seed: u64) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, json!({
        "out": out, "make": "still", "prompt_id": format!("pid-{seed}"), "endpoint": endpoint,
        "workflow_sha": "sha_dummy", "prompt": "a quiet field", "seed": seed, "inputs": [],
        "role_inputs": [], "shot_id": null, "tier": null,
        "started_at": "2026-12-29T00:00:00Z", "stage": "submission_confirmed"
    }).to_string()).unwrap();
}

#[test]
fn p1_1_node_and_endpoint_binding_enforced_across_all_three_commands() {
    let (ws, src) = setup_workspace("p1_1_bind", false, true);
    let (tmp, pol) = (ws.join("tmp"), ws.join("gpu_policy.json"));
    fs::write(&pol, r#"{"reserved_gpus":["reserved-node:gpu7","local_a6000:gpu0"],"approved_endpoint":"http://127.0.0.1:28194","approved_local_endpoint":"http://127.0.0.1:18191","max_batch_jobs":10}"#).unwrap();
    let jpath = ws.join("j.json");
    fs::write(&jpath, serde_json::to_string(&vec![still_job("o/1.png", &src, 1)]).unwrap()).unwrap();
    let (ws_s, j_s) = (ws.display().to_string(), jpath.display().to_string());
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&pol), Some(&tmp));

    assert!(resolve_live_gpu_endpoint_for_node("gpu1", "http://127.0.0.1:18191", "http://127.0.0.1:18191").is_err());
    assert!(resolve_live_gpu_endpoint_for_node("local_a6000", "http://127.0.0.1:28194", "http://127.0.0.1:28194").is_err());
    assert!(resolve_live_gpu_endpoint_for_node("local", "http://127.0.0.1:28194", "http://127.0.0.1:28194").is_err());

    assert!(!invoke_cli(&["render-batch-queue", "--root", &ws_s, "--jobs", &j_s, "--node", "gpu1", "--endpoint", "http://127.0.0.1:18191", "--dry-run"]).ok);
    assert!(!invoke_cli(&["live-gpu-still", "--root", &ws_s, "--out", "o/9.png", "--prompt", "x", "--image", "pose/src.png", "--node", "gpu1", "--endpoint", "http://127.0.0.1:18191", "--dry-run"]).ok);
    assert!(!invoke_cli(&["live-gpu-shot", "--root", &ws_s, "--shot", SAMPLE_SHOT1_ID, "--first", "pose/src.png", "--steps", "4", "--node", "gpu1", "--endpoint", "http://127.0.0.1:18191", "--dry-run"]).ok);

    write_cluster(&ws, true, true);
    fs::write(&pol, r#"{"reserved_gpus":["reserved-node:gpu7"],"approved_endpoint":"http://127.0.0.1:28194","approved_local_endpoint":"http://127.0.0.1:18191","max_batch_jobs":10}"#).unwrap();
    assert!(!invoke_cli(&["render-batch-queue", "--root", &ws_s, "--jobs", &j_s, "--machine", "local", "--endpoint", "http://127.0.0.1:28194", "--dry-run"]).ok);
    assert!(!invoke_cli(&["render-batch-queue", "--root", &ws_s, "--jobs", &j_s, "--machine", "local", "--node", "gpu1", "--dry-run"]).ok);
}

#[test]
fn p1_2_unified_local_lock_and_checkpoint_names_block_concurrent_still() {
    let (ws, src) = setup_workspace("p1_2_lock", true, true);
    let (tmp, pol) = (ws.join("tmp"), ws.join("gpu_policy.json"));
    fs::write(&pol, r#"{"reserved_gpus":["reserved-node:gpu7"],"max_batch_jobs":10}"#).unwrap();
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&pol), Some(&tmp));

    assert_eq!(canonical_gpu_machine_name("local"), "local");
    assert_eq!(canonical_gpu_machine_name("local_a6000"), "local");
    assert_eq!(gpu_machine_lock_path("local").unwrap(), gpu_machine_lock_path("local_a6000").unwrap());
    assert!(gpu_machine_lock_path("local_a6000").unwrap().ends_with("g9/local.lock"));

    let srv = FakeServer::start(Duration::from_millis(20), false, minimal_png([9, 8, 7]), Vec::new());
    let (ws_s, url) = (ws.display().to_string(), srv.url());

    let held = GpuMachineLock::acquire_for_machine("local").unwrap();
    let res = invoke_cli(&[
        "live-gpu-still", "--root", &ws_s, "--out", "o/10.png", "--prompt", "blocked",
        "--image", &src.display().to_string(), "--node", "local_a6000", "--endpoint", &url,
        "--confirm-single-click",
    ]);
    assert!(!res.ok, "live-gpu-still --node local_a6000 must fail while local.lock is held");
    assert!(srv.seeds().is_empty(), "0 HTTP posts expected while local.lock is held");
    drop(held);

    let jpath = ws.join("j.json");
    fs::write(&jpath, serde_json::to_string(&vec![still_job("o/1.png", &src, 1)]).unwrap()).unwrap();
    let ok = invoke_cli(&["render-batch-queue", "--root", &ws_s, "--jobs", &jpath.display().to_string(), "--node", "local_a6000", "--endpoint", &url]);
    assert!(ok.ok, "batch --node local_a6000 failed: {}", ok.human_text);
    assert!(tmp.join("g9/local.lock").is_file());
    assert!(!tmp.join("g9/local_a6000.lock").exists());
}

#[test]
fn p1_3_two_machine_handoff_fault_isolation_and_nonblocking_locks() {
    let (ws, src) = setup_workspace("p1_3_multi", true, true);
    let (tmp, pol) = (ws.join("tmp"), ws.join("gpu_policy.json"));
    fs::write(&pol, r#"{"reserved_gpus":["reserved-node:gpu7"],"max_batch_jobs":20}"#).unwrap();
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&pol), Some(&tmp));

    let png = minimal_png([5, 6, 7]);
    let cancel = Arc::new(AtomicBool::new(false));

    // (a) W3: local fast OK, gpu1 slow FAIL -> local waits & completes all 4!
    {
        let srv_l = FakeServer::start(Duration::from_millis(30), false, png.clone(), Vec::new());
        let srv_g = FakeServer::start(Duration::from_millis(200), true, png.clone(), Vec::new());
        let jobs = (1..=4).map(|i| still_job(&format!("o/w3_{i}.png"), &src, i)).collect::<Vec<_>>();
        let rep = run_render_batch_queue_multi(&ws, &jobs, &[
            make_cfg("local", "local_a6000", &srv_l.url(), 20.0),
            make_cfg("gpu1", "gpu1", &srv_g.url(), 20.0),
        ], Arc::clone(&cancel)).unwrap();
        assert_eq!(rep.completed, 4, "W3 all 4 jobs must complete: {rep:?}");
        assert!(rep.failed.is_empty() && rep.remaining.is_empty());
    }

    // (b) W1b: local broken fast (15ms), gpu1 healthy slow (250ms), 2 jobs -> gpu1 finishes BOTH!
    {
        let srv_l = FakeServer::start(Duration::from_millis(15), true, png.clone(), Vec::new());
        let srv_g = FakeServer::start(Duration::from_millis(250), false, png.clone(), Vec::new());
        let jobs = vec![still_job("o/w1b_1.png", &src, 11), still_job("o/w1b_2.png", &src, 12)];
        let rep = run_render_batch_queue_multi(&ws, &jobs, &[
            make_cfg("local", "local_a6000", &srv_l.url(), 5.0),
            make_cfg("gpu1", "gpu1", &srv_g.url(), 5.0),
        ], Arc::clone(&cancel)).unwrap();
        assert_eq!(rep.completed, 2, "W1b both jobs must succeed: {rep:?}");
        assert!(rep.failed.is_empty());
        assert!(srv_l.seeds().len() <= 2, "broken local must hand off early: {:?}", srv_l.seeds());
    }

    // (c) W6: external process holds local.lock 2.5s -> gpu1 finishes 3 jobs immediately (<1.8s)!
    {
        let srv_l = FakeServer::start(Duration::from_millis(30), false, png.clone(), Vec::new());
        let srv_g = FakeServer::start(Duration::from_millis(30), false, png.clone(), Vec::new());
        let held = GpuMachineLock::acquire_for_machine("local").unwrap();
        let releaser = thread::spawn(move || { thread::sleep(Duration::from_millis(2500)); drop(held); });
        let jobs = (21..=23).map(|i| still_job(&format!("o/w6_{i}.png"), &src, i)).collect::<Vec<_>>();
        let t0 = Instant::now();
        let rep = run_render_batch_queue_multi(&ws, &jobs, &[
            make_cfg("local", "local_a6000", &srv_l.url(), 5.0),
            make_cfg("gpu1", "gpu1", &srv_g.url(), 5.0),
        ], Arc::clone(&cancel)).unwrap();
        assert_eq!(rep.completed, 3, "W6 gpu1 must complete all 3 jobs: {rep:?}");
        assert!(t0.elapsed() < Duration::from_millis(1800), "W6 stalled on local.lock: {:?}", t0.elapsed());
        let _ = releaser.join();
    }

    // (d) W5: local has checkpoint & server DOWN -> gpu1 finishes 2 other jobs, o/w5_1 stays in remaining!
    {
        let dead_port = { let l = TcpListener::bind("127.0.0.1:0").unwrap(); l.local_addr().unwrap().port() };
        let dead_url = format!("http://127.0.0.1:{dead_port}");
        let srv_g = FakeServer::start(Duration::from_millis(20), false, png.clone(), Vec::new());
        let ckpt_path = ws.join("work/render_batch_active_local.json");
        write_fake_ckpt(&ckpt_path, "o/w5_1.png", &dead_url, 31);
        let jobs = vec![
            still_job("o/w5_1.png", &src, 31),
            still_job("o/w5_2.png", &src, 32),
            still_job("o/w5_3.png", &src, 33),
        ];
        let rep = run_render_batch_queue_multi(&ws, &jobs, &[
            make_cfg("local", "local_a6000", &dead_url, 5.0),
            make_cfg("gpu1", "gpu1", &srv_g.url(), 5.0),
        ], Arc::clone(&cancel)).unwrap();
        assert_eq!(rep.completed, 2, "W5 gpu1 must finish jobs 2 and 3: {rep:?}");
        assert_eq!(rep.remaining, vec!["o/w5_1.png".to_string()]);
        assert!(!srv_g.seeds().contains(&31), "W5 gpu1 must never run unresumed local job");
        assert!(ckpt_path.is_file(), "W5 local checkpoint must stay intact");
        assert!(rep.machines.iter().any(|m| m.machine == "local" && m.fatal_error.is_some()));
        let _ = fs::remove_file(&ckpt_path);
    }
}

#[test]
fn p1_4_chained_still_to_film_waits_across_machines_and_propagates_failure() {
    let (ws, src) = setup_workspace("p1_4_chain", true, true);
    let (tmp, pol) = (ws.join("tmp"), ws.join("gpu_policy.json"));
    fs::write(&pol, r#"{"reserved_gpus":["reserved-node:gpu7"],"max_batch_jobs":20}"#).unwrap();
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&pol), Some(&tmp));

    let (png, mp4) = (minimal_png([20, 40, 60]), minimal_mp4(&ws));
    let cancel = Arc::new(AtomicBool::new(false));

    // Part A (W2b success): still o/c1.png (250ms) + dependent film o/f1.mp4 on two machines
    {
        let srv_l = FakeServer::start(Duration::from_millis(250), false, png.clone(), mp4.clone());
        let srv_g = FakeServer::start(Duration::from_millis(50), false, png.clone(), mp4.clone());
        let still_abs = ws.join("o/c1.png").display().to_string();
        let jobs = vec![
            still_job("o/c1.png", &src, 41),
            RenderBatchJob {
                out: "o/f1.mp4".to_string(), make: "film".to_string(),
                args: json!({"prompt": "a quiet field", "first": still_abs, "refs": [still_abs], "seed": 42, "w": 672, "h": 384, "n": 90, "steps": 4}),
                shot_id: None, tier: None, select: true,
            },
        ];
        let rep = run_render_batch_queue_multi(&ws, &jobs, &[
            make_cfg("local", "local_a6000", &srv_l.url(), 80.0),
            make_cfg("gpu1", "gpu1", &srv_g.url(), 80.0),
        ], Arc::clone(&cancel)).unwrap();
        assert_eq!(rep.completed, 2, "W2b still and dependent film must both succeed: {rep:?}");
        assert!(rep.failed.is_empty() && ws.join("o/c1.png").is_file() && ws.join("o/f1.mp4").is_file());
    }

    // Part B (failure propagation): prerequisite fails -> dependent film fails with reason & 0 HTTP calls
    {
        let srv_l = FakeServer::start(Duration::from_millis(20), false, png.clone(), mp4.clone());
        let srv_g = FakeServer::start(Duration::from_millis(20), false, png.clone(), mp4.clone());
        let bad_abs = ws.join("o/bad_still.png").display().to_string();
        let jobs = vec![
            still_job("o/bad_still.png", &ws.join("pose/does_not_exist.png"), 51),
            RenderBatchJob {
                out: "o/f_dep.mp4".to_string(), make: "film".to_string(),
                args: json!({"prompt": "dep", "first": bad_abs, "refs": [bad_abs], "seed": 52, "w": 672, "h": 384, "n": 90, "steps": 4}),
                shot_id: None, tier: None, select: true,
            },
        ];
        let rep = run_render_batch_queue_multi(&ws, &jobs, &[
            make_cfg("local", "local_a6000", &srv_l.url(), 80.0),
            make_cfg("gpu1", "gpu1", &srv_g.url(), 80.0),
        ], Arc::clone(&cancel)).unwrap();
        assert_eq!(rep.completed, 0);
        assert!(rep.failed.contains(&"o/bad_still.png".to_string()));
        assert!(rep.failed.contains(&"o/f_dep.mp4".to_string()));
        assert!(srv_l.seeds().is_empty() && srv_g.seeds().is_empty());
        let log = fs::read_to_string(ws.join("work/render_batch_times.jsonl")).unwrap();
        assert!(log.contains("o/f_dep.mp4") && log.contains("failed"));
    }
}

#[test]
fn p2_1_and_p2_2_cross_process_dedup_and_discard_active_both() {
    let (ws, src) = setup_workspace("p2_dedup_discard", true, true);
    let (tmp, pol) = (ws.join("tmp"), ws.join("gpu_policy.json"));
    fs::write(&pol, r#"{"reserved_gpus":["reserved-node:gpu7"],"max_batch_jobs":20}"#).unwrap();
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&pol), Some(&tmp));

    let png = minimal_png([77, 88, 99]);

    // P2-1A (W4): local has checkpoint for o/w4_1.png -> single-machine gpu1 skips it (0 posts)
    {
        let srv_g = FakeServer::start(Duration::from_millis(20), false, png.clone(), Vec::new());
        let ckpt_local = ws.join("work/render_batch_active_local.json");
        write_fake_ckpt(&ckpt_local, "o/w4_1.png", "http://127.0.0.1:49999", 61);
        let rep = run_render_batch_queue(
            &ws, &[still_job("o/w4_1.png", &src, 61)],
            &make_cfg("gpu1", "gpu1", &srv_g.url(), 80.0),
            Arc::new(AtomicBool::new(false)),
        ).unwrap();
        assert_eq!(rep.completed, 0);
        assert_eq!(rep.remaining, vec!["o/w4_1.png".to_string()]);
        assert!(srv_g.seeds().is_empty());
        let _ = fs::remove_file(&ckpt_local);
    }

    // P2-1B (W8): two concurrent single-machine queues on same 4 jobs -> 4 total posts, 0 duplicates!
    {
        let srv_l = FakeServer::start(Duration::from_millis(120), false, png.clone(), Vec::new());
        let srv_g = FakeServer::start(Duration::from_millis(120), false, png.clone(), Vec::new());
        let jobs = (1..=4).map(|i| still_job(&format!("o/w8_{i}.png"), &src, 70 + i)).collect::<Vec<_>>();
        let (ws1, ws2, j1, j2) = (ws.clone(), ws.clone(), jobs.clone(), jobs.clone());
        let (c1, c2) = (make_cfg("local", "local_a6000", &srv_l.url(), 80.0), make_cfg("gpu1", "gpu1", &srv_g.url(), 80.0));
        let h1 = thread::spawn(move || run_render_batch_queue(&ws1, &j1, &c1, Arc::new(AtomicBool::new(false))).unwrap());
        let h2 = thread::spawn(move || run_render_batch_queue(&ws2, &j2, &c2, Arc::new(AtomicBool::new(false))).unwrap());
        let (_r1, _r2) = (h1.join().unwrap(), h2.join().unwrap());
        let mut all_seeds = srv_l.seeds();
        all_seeds.extend(srv_g.seeds());
        let uniq: BTreeSet<u64> = all_seeds.iter().copied().collect();
        assert_eq!(all_seeds.len(), 4, "W8 must submit 4 total (0 duplicates): l={:?} g={:?}", srv_l.seeds(), srv_g.seeds());
        assert_eq!(uniq.len(), 4, "W8 duplicate seed submitted: {all_seeds:?}");
        for i in 1..=4 { assert!(ws.join(format!("o/w8_{i}.png")).is_file()); }
    }

    // P2-2: --discard-active --machine both respects locks and clears both checkpoints
    {
        let (ckpt_l, ckpt_g) = (ws.join("work/render_batch_active_local.json"), ws.join("work/render_batch_active_gpu1.json"));
        write_fake_ckpt(&ckpt_l, "o/x.png", "http://127.0.0.1:28194", 1);
        write_fake_ckpt(&ckpt_g, "o/y.png", "http://127.0.0.1:28194", 2);
        let ws_s = ws.display().to_string();

        let held = GpuMachineLock::acquire_for_machine("local").unwrap();
        let locked = invoke_cli(&["render-batch-queue", "--root", &ws_s, "--discard-active", "--machine", "both", "--confirm-single-click"]);
        assert!(!locked.ok && ckpt_l.is_file() && ckpt_g.is_file());
        drop(held);

        let ok = invoke_cli(&["render-batch-queue", "--root", &ws_s, "--discard-active", "--machine", "both", "--confirm-single-click"]);
        assert!(ok.ok, "--discard-active --machine both failed: {}", ok.human_text);
        assert!(!ckpt_l.exists() && !ckpt_g.exists());
    }
}
