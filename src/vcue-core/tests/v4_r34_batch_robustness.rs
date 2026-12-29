//! R34 batch-queue robustness regression tests (1 P1 + 3 P2s):
//! - Item 1 (P1): Waiting run re-checks `render_batch_active_<machine>.json` after acquiring lock;
//!   resumes same-list dead-run checkpoints with 0 duplicate POSTs, stops fail-closed leaving
//!   foreign-list checkpoints untouched (in single and `both` runs), and `run_one_batch_job` never
//!   overwrites an existing active checkpoint.
//! - Item 2 (P2): Lock/checkpoint name always matches the actual node; rejects `--machine gpu2`,
//!   `--machine gpu2 --node gpu1`, `--machine both --node local_a6000`, `--machine both --local-node gpu1`,
//!   and duplicate endpoints across machines.
//! - Item 3 (P2): Failed job on `local` retries immediately on `local` when `gpu1.lock` is held
//!   by another process instead of stalling idle for 20s.
//! - Item 4 (P2): Dependent job whose input is being produced by another process (active checkpoint
//!   or per-output claim lock) is reported as `remaining` (NOT `failed`, 0 error rows).

use serde_json::{json, Value};
use std::collections::BTreeMap;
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
    let d = base.join(format!(
        "vcue_r34_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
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

fn setup_ws(ws: &Path, allow_gpu1: bool, allow_local: bool) -> (PathBuf, PathBuf) {
    create_gen09_sample_project(ws).unwrap();
    let mut catalog = ModelCatalog::load(&ws.join(MODELS_V1_FILENAME)).unwrap();
    catalog.allow_live_gpu = true;
    catalog.save_atomic(&ws.join(MODELS_V1_FILENAME)).unwrap();

    let cluster = json!({
        "schema": SCHEMA_CLUSTER,
        "default_node": "gpu1",
        "nodes": [
            { "id": "local_a6000", "host": "127.0.0.1", "via": "direct", "allow": allow_local,
              "gpus": [{"index": 0, "name": "RTX A6000", "vram_gb": 48, "role": "general", "allow": allow_local, "port": 18191}] },
            { "id": "gpu1", "host": "127.0.0.1", "via": "ssh_tunnel", "allow": allow_gpu1,
              "gpus": [{"index": 0, "name": "RTX 5090", "vram_gb": 32, "role": "general", "allow": allow_gpu1, "port": 28194}] }
        ],
        "never_gpus": ["reserved:gpu9"]
    });
    fs::write(ws.join("vcue_cluster.json"), serde_json::to_string_pretty(&cluster).unwrap()).unwrap();
    let seed_png = ws.join("seed_in.png");
    fs::write(&seed_png, minimal_png([40, 140, 220])).unwrap();
    let policy = ws.join("gpu_policy.json");
    fs::write(&policy, r#"{"reserved_gpus": ["reserved:gpu9"], "max_batch_jobs": 20}"#).unwrap();
    (policy, seed_png)
}

fn read_http(stream: &mut TcpStream) -> Option<(String, String, Vec<u8>)> {
    stream.set_read_timeout(Some(Duration::from_secs(3))).ok();
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let hdr_end = loop {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..hdr_end]);
    let mut lines = head.lines();
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut clen = 0usize;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                clen = v.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = buf[hdr_end..].to_vec();
    while body.len() < clen {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(clen);
    Some((method, path, body))
}

fn send_http(stream: &mut TcpStream, status: u16, ctype: &str, body: &[u8]) {
    let reason = if status == 200 { "OK" } else { "Not Found" };
    let hdr = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(hdr.as_bytes());
    let _ = stream.write_all(body);
}

struct FakeComfy {
    endpoint: String,
    posts: Arc<AtomicUsize>,
    history: Arc<Mutex<BTreeMap<String, Value>>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl FakeComfy {
    fn start(delay_ms: u64, fail_first_n: usize) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert_ne!(port, 18191);
        assert_ne!(port, 28194);
        listener.set_nonblocking(true).unwrap();

        let posts = Arc::new(AtomicUsize::new(0));
        let history = Arc::new(Mutex::new(BTreeMap::<String, Value>::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let png_bytes = Arc::new(minimal_png([12, 200, 90]));

        let (p2, h2, s2, png2) = (
            Arc::clone(&posts),
            Arc::clone(&history),
            Arc::clone(&stop),
            Arc::clone(&png_bytes),
        );
        let handle = thread::spawn(move || {
            while !s2.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let Some((method, path, body)) = read_http(&mut stream) else {
                            continue;
                        };
                        if method == "POST" && path == "/upload/image" {
                            send_http(&mut stream, 200, "application/json", br#"{"name":"up.png"}"#);
                        } else if method == "POST" && path == "/prompt" {
                            let n = p2.fetch_add(1, Ordering::SeqCst);
                            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                            let pid = v
                                .get("prompt_id")
                                .and_then(Value::as_str)
                                .unwrap_or("p")
                                .to_string();
                            if delay_ms > 0 {
                                thread::sleep(Duration::from_millis(delay_ms));
                            }
                            let rec = if n < fail_first_n {
                                json!({ "status": { "status_str": "error", "completed": true } })
                            } else {
                                json!({
                                    "status": {
                                        "status_str": "success",
                                        "completed": true,
                                        "messages": [
                                            ["execution_start", {"timestamp": 1000}],
                                            ["execution_success", {"timestamp": 1250}]
                                        ]
                                    },
                                    "outputs": { "9": { "images": [{ "filename": "out.png", "subfolder": "", "type": "output" }] } }
                                })
                            };
                            h2.lock().unwrap().insert(pid.clone(), rec);
                            let resp = json!({ "prompt_id": pid }).to_string();
                            send_http(&mut stream, 200, "application/json", resp.as_bytes());
                        } else if method == "GET" && path == "/queue" {
                            send_http(&mut stream, 200, "application/json", br#"{"queue_running":[],"queue_pending":[]}"#);
                        } else if method == "GET" && path.starts_with("/history/") {
                            let pid = path.trim_start_matches("/history/");
                            let map = h2.lock().unwrap();
                            let resp = match map.get(pid) {
                                Some(rec) => json!({ pid: rec }).to_string(),
                                None => "{}".to_string(),
                            };
                            send_http(&mut stream, 200, "application/json", resp.as_bytes());
                        } else if method == "GET" && path.starts_with("/view") {
                            send_http(&mut stream, 200, "image/png", &png2);
                        } else {
                            send_http(&mut stream, 404, "text/plain", b"not found");
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            endpoint: format!("http://127.0.0.1:{port}"),
            posts,
            history,
            stop,
            handle: Some(handle),
        }
    }

    fn seed_completed_history(&self, prompt_id: &str) {
        self.history.lock().unwrap().insert(
            prompt_id.to_string(),
            json!({
                "status": { "status_str": "success", "completed": true },
                "outputs": { "9": { "images": [{ "filename": "out.png", "subfolder": "", "type": "output" }] } }
            }),
        );
    }
}

impl Drop for FakeComfy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn still_job(out: &str, seed: u64, img: &Path) -> RenderBatchJob {
    RenderBatchJob {
        out: out.to_string(),
        make: "still".to_string(),
        args: json!({ "prompt": "quiet valley", "images": [img.display().to_string()], "seed": seed }),
        shot_id: None,
        tier: None,
        select: true,
    }
}

fn make_cfg(machine: &str, node: &str, ep: &str) -> RenderBatchQueueConfig {
    let mut c = RenderBatchQueueConfig::default().with_approved_endpoint(ep);
    c.machine_name = machine.to_string();
    c.target_node_id = node.to_string();
    c.portion_budget_secs = 5.0;
    c.portion_release_pause_ms = 20;
    c.retry_delay_ms = 40;
    c.timeouts.poll_interval = Duration::from_millis(20);
    c.timeouts.max_wait = Duration::from_secs(10);
    c
}

#[test]
fn r34_p1_rechecks_checkpoint_after_acquiring_lock_single_and_both() {
    let ws = temp_ws("p1_ckpt");
    let tmp = temp_ws("p1_tmp");
    let (pol, seed_png) = setup_ws(&ws, true, true);
    let _env = EnvGuard::set(None, Some(&pol), Some(&tmp));

    let srv_g = FakeComfy::start(20, 0);
    let srv_l = FakeComfy::start(20, 0);

    // 1. Same-list dead checkpoint appears while waiting on gpu1.lock:
    //    must RESUME it with 0 duplicate POSTs instead of overwriting!
    let j1 = still_job("o/1.png", 101, &seed_png);
    let j2 = still_job("o/2.png", 102, &seed_png);
    let dry = dry_run_render_batch_queue(&ws, &[j1.clone(), j2.clone()], &make_cfg("gpu1", "gpu1", &srv_g.endpoint)).unwrap();
    let wf_sha_2 = dry.items[1].workflow_sha.clone().unwrap();
    srv_g.seed_completed_history("dead_pid_2");

    // Hold gpu1.lock in a background thread, write checkpoint for o/2.png (same list) after 80ms, then release!
    let lock_path = gpu_machine_lock_path("gpu1").unwrap();
    let ckpt_path = ws.join("work/render_batch_active_gpu1.json");
    let hold_lock = GpuMachineLock::acquire_path(&lock_path).unwrap();
    let ckpt_clone = ckpt_path.clone();
    let ep_clone = srv_g.endpoint.clone();
    let releaser = thread::spawn(move || {
        thread::sleep(Duration::from_millis(120));
        fs::create_dir_all(ckpt_clone.parent().unwrap()).unwrap();
        let ckpt = json!({
            "out": "o/2.png", "make": "still", "prompt_id": "dead_pid_2",
            "endpoint": ep_clone, "workflow_sha": wf_sha_2, "prompt": "quiet valley",
            "seed": 102, "inputs": [], "role_inputs": [], "shot_id": null, "tier": null,
            "started_at": "2026-12-29T00:00:00Z", "stage": "submission_confirmed"
        });
        fs::write(&ckpt_clone, serde_json::to_string_pretty(&ckpt).unwrap()).unwrap();
        drop(hold_lock);
    });

    let rep = run_render_batch_queue(
        &ws,
        &[j1.clone(), j2.clone()],
        &make_cfg("gpu1", "gpu1", &srv_g.endpoint),
        Arc::new(AtomicBool::new(false)),
    )
    .expect("same-list dead checkpoint must resume cleanly");
    releaser.join().unwrap();
    assert_eq!(rep.resumed, 1, "dead same-list job must be resumed");
    assert_eq!(rep.completed, 2);
    assert_eq!(srv_g.posts.load(Ordering::SeqCst), 1, "resumed job must cause 0 duplicate POSTs");
    assert!(ws.join("o/1.png").is_file() && ws.join("o/2.png").is_file());
    assert!(!ckpt_path.exists());

    // 2. Foreign-list dead checkpoint appears in `--machine both` while gpu1 waits on lock:
    //    gpu1 MUST stop fail-closed leaving foreign checkpoint untouched, while local finishes list 2!
    let foreign_ckpt = json!({
        "out": "o/foreign.png", "make": "still", "prompt_id": "foreign_pid",
        "endpoint": srv_g.endpoint, "workflow_sha": "wf_foreign", "prompt": "other list",
        "seed": 999, "inputs": [], "role_inputs": [], "shot_id": null, "tier": null,
        "started_at": "2026-12-29T00:00:00Z", "stage": "submission_confirmed"
    });
    let hold_lock2 = GpuMachineLock::acquire_path(&lock_path).unwrap();
    let ckpt_clone2 = ckpt_path.clone();
    let releaser2 = thread::spawn(move || {
        thread::sleep(Duration::from_millis(120));
        fs::write(&ckpt_clone2, serde_json::to_string_pretty(&foreign_ckpt).unwrap()).unwrap();
        drop(hold_lock2);
    });

    let j11 = still_job("o/11.png", 111, &seed_png);
    let j12 = still_job("o/12.png", 112, &seed_png);
    let multi_rep = run_render_batch_queue_multi(
        &ws,
        &[j11, j12],
        &[
            make_cfg("local", "local_a6000", &srv_l.endpoint),
            make_cfg("gpu1", "gpu1", &srv_g.endpoint),
        ],
        Arc::new(AtomicBool::new(false)),
    )
    .expect("local must survive when gpu1 hits foreign checkpoint");
    releaser2.join().unwrap();
    assert!(ckpt_path.is_file(), "foreign checkpoint must be left untouched");
    let kept: Value = serde_json::from_str(&fs::read_to_string(&ckpt_path).unwrap()).unwrap();
    assert_eq!(kept["out"].as_str(), Some("o/foreign.png"));
    assert_eq!(multi_rep.completed, 2, "local should finish all list-2 jobs");
    assert!(multi_rep.failed.is_empty() && multi_rep.remaining.is_empty());

    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn r34_p2_node_lock_binding_rejects_mismatched_machine_node_and_both_flags() {
    let ws = temp_ws("p2_flags");
    let tmp = temp_ws("p2_flags_tmp");
    let (pol, seed_png) = setup_ws(&ws, true, true);
    fs::write(
        &pol,
        r#"{"reserved_gpus": ["reserved:gpu9"], "max_batch_jobs": 10, "approved_endpoint": "http://127.0.0.1:28194", "approved_local_endpoint": "http://127.0.0.1:18191"}"#,
    )
    .unwrap();
    let _env = EnvGuard::set(None, Some(&pol), Some(&tmp));

    let jobs_path = ws.join("j.json");
    fs::write(&jobs_path, serde_json::to_string(&vec![still_job("o/1.png", 1, &seed_png)]).unwrap()).unwrap();
    let opts = DispatchOptions {
        root: Some(ws.clone()),
        dry_run: true,
        json: true,
    };

    for (label, args) in [
        ("machine gpu2", json!({ "jobs": jobs_path, "machine": "gpu2" })),
        ("machine gpu2 node gpu1", json!({ "jobs": jobs_path, "machine": "gpu2", "node": "gpu1" })),
        ("both+node local", json!({ "jobs": jobs_path, "machine": "both", "node": "local_a6000" })),
        ("both+local-node gpu1", json!({ "jobs": jobs_path, "machine": "both", "local_node": "gpu1" })),
        ("local+node gpu1", json!({ "jobs": jobs_path, "machine": "local", "node": "gpu1" })),
        ("gpu1+node local", json!({ "jobs": jobs_path, "machine": "gpu1", "node": "local_a6000" })),
    ] {
        let out = dispatch("render-batch-queue", &args, &opts);
        assert!(
            !out.ok,
            "case '{label}' must be refused, got ok: {}",
            out.human_text
        );
    }

    // Valid flags must still succeed in dry-run (0 sockets).
    for (label, args) in [
        ("LOCAL", json!({ "jobs": jobs_path, "machine": "LOCAL" })),
        ("machine local_a6000", json!({ "jobs": jobs_path, "machine": "local_a6000" })),
        ("both default", json!({ "jobs": jobs_path, "machine": "both" })),
    ] {
        let out = dispatch("render-batch-queue", &args, &opts);
        assert!(
            out.ok,
            "valid case '{label}' should pass dry-run, got: {}",
            out.human_text
        );
    }

    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn r34_p2_local_retries_immediately_when_gpu1_lock_is_held_by_other_process() {
    let ws = temp_ws("p2_busy");
    let tmp = temp_ws("p2_busy_tmp");
    let (pol, seed_png) = setup_ws(&ws, true, true);
    let _env = EnvGuard::set(None, Some(&pol), Some(&tmp));

    let srv_g = FakeComfy::start(20, 0);
    let srv_l = FakeComfy::start(40, 1); // local fails ONCE then succeeds!

    let lock_path = gpu_machine_lock_path("gpu1").unwrap();
    fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
    let mut holder = Command::new("flock")
        .arg(&lock_path)
        .args(["sleep", "8"])
        .spawn()
        .expect("spawn external flock");
    thread::sleep(Duration::from_millis(120));

    let t0 = Instant::now();
    let rep = run_render_batch_queue_multi(
        &ws,
        &[still_job("o/1.png", 1, &seed_png)],
        &[
            make_cfg("local", "local_a6000", &srv_l.endpoint),
            make_cfg("gpu1", "gpu1", &srv_g.endpoint),
        ],
        Arc::new(AtomicBool::new(false)),
    )
    .expect("both run should succeed via local retry");
    let elapsed = t0.elapsed();
    let _ = holder.kill();
    let _ = holder.wait();

    assert_eq!(rep.completed, 1);
    assert!(rep.failed.is_empty() && rep.remaining.is_empty());
    assert_eq!(srv_g.posts.load(Ordering::SeqCst), 0);
    assert_eq!(srv_l.posts.load(Ordering::SeqCst), 2, "local should fail once then retry immediately");
    assert!(
        elapsed < Duration::from_secs(3),
        "local stalled waiting for locked gpu1 ({elapsed:?} >= 3s)"
    );

    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn r34_p2_dependent_job_with_externally_active_input_is_remaining_not_failed() {
    let ws = temp_ws("p2_dep");
    let tmp = temp_ws("p2_dep_tmp");
    let (pol, seed_png) = setup_ws(&ws, true, true);
    let _env = EnvGuard::set(None, Some(&pol), Some(&tmp));

    let srv_g = FakeComfy::start(20, 0);

    // Simulate `local` currently building `o/1.png` via active checkpoint (like x3/x4).
    fs::create_dir_all(ws.join("work")).unwrap();
    let local_ckpt = json!({
        "out": "o/1.png", "make": "still", "prompt_id": "local_in_flight",
        "endpoint": "http://127.0.0.1:18191", "workflow_sha": "wf_l", "prompt": "step 1",
        "seed": 1, "inputs": [], "role_inputs": [], "shot_id": null, "tier": null,
        "started_at": "2026-12-29T00:00:00Z", "stage": "submission_confirmed"
    });
    fs::write(
        ws.join("work/render_batch_active_local.json"),
        serde_json::to_string_pretty(&local_ckpt).unwrap(),
    )
    .unwrap();

    let jobs = vec![
        still_job("o/1.png", 1, &seed_png),
        still_job("o/2.png", 2, &ws.join("o/1.png")),
        still_job("o/3.png", 3, &seed_png),
    ];
    let rep = run_render_batch_queue(
        &ws,
        &jobs,
        &make_cfg("gpu1", "gpu1", &srv_g.endpoint),
        Arc::new(AtomicBool::new(false)),
    )
    .expect("gpu1 run should finish o/3 and defer o/1 & o/2");

    assert_eq!(rep.completed, 1, "o/3.png should complete");
    assert!(
        rep.failed.is_empty(),
        "o/2.png whose input o/1.png is being built by local must NOT fail: {:?}",
        rep.failed
    );
    assert!(rep.remaining.contains(&"o/1.png".to_string()));
    assert!(
        rep.remaining.contains(&"o/2.png".to_string()),
        "o/2.png must be in remaining, got {:?}",
        rep.remaining
    );
    assert!(ws.join("o/3.png").is_file());

    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&tmp);
}
