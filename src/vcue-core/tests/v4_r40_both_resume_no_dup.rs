//! R40 P1 regression tests (`v0.0.14`): `--machine both` zero-duplicate checkpoint resume
//! when:
//! 1. A slow resuming machine (`gpu1`) resumes a same-list dead checkpoint that appeared while
//!    waiting on `gpu1.lock`, while a fast peer (`local`) is running the remaining list.
//! 2. A 3rd party holds `gpu1.lock` while a dead `gpu1` checkpoint exists and a fast peer
//!    (`local`) runs the remaining jobs — `local` must defer the checkpointed output instead
//!    of submitting it, and `gpu1` must resume it once `gpu1.lock` is released.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;
use vcue_core::render_batch_queue::{
    dry_run_render_batch_queue, run_render_batch_queue_multi, RenderBatchQueueConfig,
};
use vcue_core::create_gen09_sample_project;
use vcue_job::{
    gpu_machine_lock_path, GpuMachineLock, ModelCatalog, RenderBatchJob, MODELS_V1_FILENAME,
};
use vcue_model::{ENV_VCUE_GPU_POLICY_PATH, ENV_VCUE_RESERVED_GPUS, SCHEMA_CLUSTER};

fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

struct EnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev: Vec<(&'static str, Option<String>)>,
}

impl EnvGuard {
    fn set(policy: &Path, tmpdir: &Path) -> Self {
        let lock = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let keys = [ENV_VCUE_GPU_POLICY_PATH, "TMPDIR", ENV_VCUE_RESERVED_GPUS];
        let prev = keys
            .iter()
            .map(|&k| (k, std::env::var(k).ok()))
            .collect();
        std::env::set_var(ENV_VCUE_GPU_POLICY_PATH, policy);
        std::env::set_var("TMPDIR", tmpdir);
        std::env::remove_var(ENV_VCUE_RESERVED_GPUS);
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
        "vcue_r40_{tag}_{}_{}",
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
                crc = if (crc & 1) != 0 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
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

fn setup_ws(ws: &Path) -> (PathBuf, PathBuf) {
    create_gen09_sample_project(ws).unwrap();
    let mut catalog = ModelCatalog::load(&ws.join(MODELS_V1_FILENAME)).unwrap();
    catalog.allow_live_gpu = true;
    catalog.save_atomic(&ws.join(MODELS_V1_FILENAME)).unwrap();

    let cluster = json!({
        "schema": SCHEMA_CLUSTER,
        "default_node": "gpu1",
        "nodes": [
            { "id": "local_a6000", "host": "127.0.0.1", "via": "direct", "allow": true,
              "gpus": [{"index": 0, "name": "RTX A6000", "vram_gb": 48, "role": "general", "allow": true, "port": 18191}] },
            { "id": "gpu1", "host": "127.0.0.1", "via": "ssh_tunnel", "allow": true,
              "gpus": [{"index": 0, "name": "RTX 5090", "vram_gb": 32, "role": "general", "allow": true, "port": 28194}] }
        ],
        "never_gpus": ["reserved:gpu9"]
    });
    fs::write(
        ws.join("vcue_cluster.json"),
        serde_json::to_string_pretty(&cluster).unwrap(),
    )
    .unwrap();
    let seed_png = ws.join("seed_in.png");
    fs::write(&seed_png, minimal_png([40, 140, 220])).unwrap();
    let policy = ws.join("gpu_policy.json");
    fs::write(
        &policy,
        r#"{"reserved_gpus": ["reserved:gpu9"], "max_batch_jobs": 20}"#,
    )
    .unwrap();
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

fn extract_seed_from_prompt(v: &Value) -> Option<u64> {
    let prompt = v.get("prompt")?.as_object()?;
    for node in prompt.values() {
        if let Some(inputs) = node.get("inputs").and_then(Value::as_object) {
            if let Some(seed) = inputs.get("seed").and_then(Value::as_u64) {
                return Some(seed);
            }
            if let Some(seed) = inputs.get("noise_seed").and_then(Value::as_u64) {
                return Some(seed);
            }
        }
    }
    None
}

struct SeedTrackingComfy {
    endpoint: String,
    submitted_seeds: Arc<Mutex<Vec<u64>>>,
    history: Arc<Mutex<BTreeMap<String, Value>>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl SeedTrackingComfy {
    fn start(post_delay_ms: u64, history_delay_ms: u64) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert_ne!(port, 18191);
        assert_ne!(port, 28194);
        listener.set_nonblocking(true).unwrap();

        let submitted_seeds = Arc::new(Mutex::new(Vec::<u64>::new()));
        let history = Arc::new(Mutex::new(BTreeMap::<String, Value>::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let png_bytes = Arc::new(minimal_png([24, 180, 120]));

        let (ss2, h2, s2, png2) = (
            Arc::clone(&submitted_seeds),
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
                            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                            if let Some(seed) = extract_seed_from_prompt(&v) {
                                ss2.lock().unwrap().push(seed);
                            }
                            let pid = v
                                .get("prompt_id")
                                .and_then(Value::as_str)
                                .unwrap_or("p")
                                .to_string();
                            if post_delay_ms > 0 {
                                thread::sleep(Duration::from_millis(post_delay_ms));
                            }
                            let rec = json!({
                                "status": {
                                    "status_str": "success",
                                    "completed": true,
                                    "messages": [
                                        ["execution_start", {"timestamp": 1000}],
                                        ["execution_success", {"timestamp": 1200}]
                                    ]
                                },
                                "outputs": { "9": { "images": [{ "filename": "out.png", "subfolder": "", "type": "output" }] } }
                            });
                            h2.lock().unwrap().insert(pid.clone(), rec);
                            let resp = json!({ "prompt_id": pid }).to_string();
                            send_http(&mut stream, 200, "application/json", resp.as_bytes());
                        } else if method == "GET" && path == "/queue" {
                            send_http(
                                &mut stream,
                                200,
                                "application/json",
                                br#"{"queue_running":[],"queue_pending":[]}"#,
                            );
                        } else if method == "GET" && path.starts_with("/history/") {
                            if history_delay_ms > 0 {
                                thread::sleep(Duration::from_millis(history_delay_ms));
                            }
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
            submitted_seeds,
            history,
            stop,
            handle: Some(handle),
        }
    }

    fn seed_completed_history(&self, prompt_id: &str) {
        self.history.lock().unwrap().insert(
            prompt_id.to_string(),
            json!({
                "status": {
                    "status_str": "success",
                    "completed": true,
                    "messages": [
                        ["execution_start", {"timestamp": 2000}],
                        ["execution_success", {"timestamp": 3500}]
                    ]
                },
                "outputs": { "9": { "images": [{ "filename": "out.png", "subfolder": "", "type": "output" }] } }
            }),
        );
    }

    fn seeds(&self) -> Vec<u64> {
        self.submitted_seeds.lock().unwrap().clone()
    }
}

impl Drop for SeedTrackingComfy {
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
        args: json!({
            "prompt": format!("quiet valley seed {seed}"),
            "images": [img.display().to_string()],
            "seed": seed
        }),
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
    c.portion_release_pause_ms = 10;
    c.retry_delay_ms = 20;
    c.timeouts.poll_interval = Duration::from_millis(20);
    c.timeouts.max_wait = Duration::from_secs(10);
    c
}

#[test]
fn r40_p1_both_slow_resuming_gpu1_and_fast_local_never_duplicate_checkpointed_seed() {
    let ws = temp_ws("slow_resume");
    let tmp = temp_ws("slow_resume_tmp");
    let (pol, seed_png) = setup_ws(&ws);
    let _env = EnvGuard::set(&pol, &tmp);

    // gpu1 is slow on /history/ (450ms) and POST (300ms); local is very fast (10ms).
    let srv_g = SeedTrackingComfy::start(300, 450);
    let srv_l = SeedTrackingComfy::start(10, 10);

    let jobs: Vec<RenderBatchJob> = (1..=6)
        .map(|i| still_job(&format!("o/j{i}.png"), 1000 + i as u64, &seed_png))
        .collect();
    let dry = dry_run_render_batch_queue(&ws, &jobs, &make_cfg("gpu1", "gpu1", &srv_g.endpoint))
        .unwrap();
    // Simulate a prior `both` run killed mid-flight on job #4 (seed 1004) on gpu1.
    let target_idx = 3usize;
    let wf_sha = dry.items[target_idx].workflow_sha.clone().unwrap();
    srv_g.seed_completed_history("killed_pid_1004");

    // Hold gpu1.lock briefly so our `both` run starts WITHOUT seeing the checkpoint in Phase 1,
    // then the dead checkpoint for o/j4.png (seed 1004) appears and gpu1.lock is released!
    let lock_path = gpu_machine_lock_path("gpu1").unwrap();
    let ckpt_path = ws.join("work/render_batch_active_gpu1.json");
    let hold_lock = GpuMachineLock::acquire_path(&lock_path).unwrap();
    let ckpt_clone = ckpt_path.clone();
    let ep_clone = srv_g.endpoint.clone();
    let releaser = thread::spawn(move || {
        thread::sleep(Duration::from_millis(25));
        fs::create_dir_all(ckpt_clone.parent().unwrap()).unwrap();
        let ckpt = json!({
            "out": "o/j4.png", "make": "still", "prompt_id": "killed_pid_1004",
            "endpoint": ep_clone, "workflow_sha": wf_sha, "prompt": "quiet valley seed 1004",
            "seed": 1004, "inputs": [], "role_inputs": [], "shot_id": null, "tier": null,
            "started_at": "2026-12-29T00:00:00Z", "stage": "submission_confirmed"
        });
        fs::write(&ckpt_clone, serde_json::to_string_pretty(&ckpt).unwrap()).unwrap();
        drop(hold_lock);
    });

    let rep = run_render_batch_queue_multi(
        &ws,
        &jobs,
        &[
            make_cfg("gpu1", "gpu1", &srv_g.endpoint),
            make_cfg("local", "local_a6000", &srv_l.endpoint),
        ],
        Arc::new(AtomicBool::new(false)),
    )
    .expect("both run must succeed");
    releaser.join().unwrap();

    assert_eq!(rep.resumed, 1, "killed job #4 must be resumed once");
    assert_eq!(rep.completed, jobs.len(), "all 6 jobs must complete");
    assert!(rep.failed.is_empty() && rep.remaining.is_empty());
    for j in &jobs {
        assert!(ws.join(&j.out).is_file(), "missing output {}", j.out);
    }

    // Count total submissions per seed across BOTH machines: seed 1004 must have 0 new POSTs
    // (it was already submitted before kill and resumed), and every other seed must have == 1 POST!
    let mut counts: BTreeMap<u64, usize> = BTreeMap::new();
    for s in srv_g.seeds().into_iter().chain(srv_l.seeds().into_iter()) {
        *counts.entry(s).or_insert(0) += 1;
    }
    assert_eq!(
        counts.get(&1004).copied().unwrap_or(0),
        0,
        "resumed seed 1004 must NEVER be submitted a second time by local or gpu1! counts={counts:?}"
    );
    for seed in [1001u64, 1002, 1003, 1005, 1006] {
        assert_eq!(
            counts.get(&seed).copied().unwrap_or(0),
            1,
            "seed {seed} must be submitted exactly once; counts={counts:?}"
        );
    }

    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn r40_p1_both_third_party_holds_gpu1_lock_local_defers_checkpointed_job_without_duplicating() {
    let ws = temp_ws("third_party_lock");
    let tmp = temp_ws("third_party_lock_tmp");
    let (pol, seed_png) = setup_ws(&ws);
    let _env = EnvGuard::set(&pol, &tmp);

    let srv_g = SeedTrackingComfy::start(50, 50);
    let srv_l = SeedTrackingComfy::start(10, 10);

    let jobs: Vec<RenderBatchJob> = (1..=4)
        .map(|i| still_job(&format!("o/k{i}.png"), 2000 + i as u64, &seed_png))
        .collect();
    let dry = dry_run_render_batch_queue(&ws, &jobs, &make_cfg("gpu1", "gpu1", &srv_g.endpoint))
        .unwrap();
    let wf_sha = dry.items[1].workflow_sha.clone().unwrap();
    srv_g.seed_completed_history("killed_pid_2002");

    // Third party holds gpu1.lock for 600ms while a dead gpu1 checkpoint for o/k2.png (seed 2002)
    // appears AFTER `both` starts. Fast `local` finishes k1, k3, k4 in ~30ms and reaches k2 while
    // `gpu1` is STILL blocked on `gpu1.lock`! `local` MUST defer k2 (0 POSTs for seed 2002), and
    // once the 3rd party drops `gpu1.lock`, `gpu1` MUST resume k2 and finish!
    let lock_path = gpu_machine_lock_path("gpu1").unwrap();
    let ckpt_path = ws.join("work/render_batch_active_gpu1.json");
    let hold_lock = GpuMachineLock::acquire_path(&lock_path).unwrap();
    let ckpt_clone = ckpt_path.clone();
    let ep_clone = srv_g.endpoint.clone();
    let releaser = thread::spawn(move || {
        thread::sleep(Duration::from_millis(15));
        fs::create_dir_all(ckpt_clone.parent().unwrap()).unwrap();
        let ckpt = json!({
            "out": "o/k2.png", "make": "still", "prompt_id": "killed_pid_2002",
            "endpoint": ep_clone, "workflow_sha": wf_sha, "prompt": "quiet valley seed 2002",
            "seed": 2002, "inputs": [], "role_inputs": [], "shot_id": null, "tier": null,
            "started_at": "2026-12-29T00:00:00Z", "stage": "submission_confirmed"
        });
        fs::write(&ckpt_clone, serde_json::to_string_pretty(&ckpt).unwrap()).unwrap();
        // Keep holding gpu1.lock long enough for fast `local` to finish all other jobs and encounter k2!
        thread::sleep(Duration::from_millis(450));
        drop(hold_lock);
    });

    let rep = run_render_batch_queue_multi(
        &ws,
        &jobs,
        &[
            make_cfg("gpu1", "gpu1", &srv_g.endpoint),
            make_cfg("local", "local_a6000", &srv_l.endpoint),
        ],
        Arc::new(AtomicBool::new(false)),
    )
    .expect("both run must finish cleanly after 3rd-party lock release");
    releaser.join().unwrap();

    assert_eq!(rep.resumed, 1, "gpu1 must resume k2 once 3rd-party lock releases");
    assert_eq!(rep.completed, jobs.len());
    assert!(rep.failed.is_empty() && rep.remaining.is_empty());
    for j in &jobs {
        assert!(ws.join(&j.out).is_file(), "missing output {}", j.out);
    }

    let mut counts: BTreeMap<u64, usize> = BTreeMap::new();
    for s in srv_g.seeds().into_iter().chain(srv_l.seeds().into_iter()) {
        *counts.entry(s).or_insert(0) += 1;
    }
    assert_eq!(
        counts.get(&2002).copied().unwrap_or(0),
        0,
        "checkpointed seed 2002 must NEVER be duplicated by local while gpu1.lock is held! counts={counts:?}"
    );
    for seed in [2001u64, 2003, 2004] {
        assert_eq!(
            counts.get(&seed).copied().unwrap_or(0),
            1,
            "seed {seed} must be submitted exactly once; counts={counts:?}"
        );
    }

    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&tmp);
}
