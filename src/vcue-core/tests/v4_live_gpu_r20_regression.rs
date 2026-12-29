//! Regression tests for R20 Order 3 review findings (P1-1..5 & P2-1..4):
//! - P1-1: Timeout (`Uncertain`) stops queue fail-closed without re-submitting or overwriting
//!   checkpoint; `/history` HTTP 500 during resume keeps checkpoint (0 duplicate POSTs).
//! - P1-2: Changed job args/seed/prompt after crash refuses to write stale output into `out`.
//! - P1-3: Misspelled `shot_id` refused in `--dry-run` and live run (0 POSTs); interrupted
//!   registration (`output_written_pending_register`) retries registration only (0 GPU POSTs).
//! - P1-4: Every new submission/retry mints a fresh `prompt_id` so fail-once OOM retries succeed
//!   on `render-batch-queue`, `live-gpu-still`, and `live-gpu-shot` even when ComfyUI retains
//!   old `/history/{old_id}` error entries.
//! - P1-5 & P2-1/2: `--dryrun` typo refused (exit 2), chained `--write-jobs` passes `--dry-run`,
//!   and `vcue_new.json` / `w` overflow / unknown `args` key (`sede`) / film `steps=6` refused.
//! - P2-3 & P2-4: Shared `$TMPDIR/g9/gpu1.lock` blocks `live-gpu-still` & `live-gpu-shot` while
//!   held, and unset `TMPDIR` is refused (no fallback).

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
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
    prev_tmp: Option<String>,
}

impl EnvGuard {
    fn set(reserved: Option<&str>, policy_path: Option<&Path>, tmpdir: Option<&Path>) -> Self {
        let lock = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let (prev_res, prev_pol, prev_tmp) = (
            std::env::var(ENV_VCUE_RESERVED_GPUS).ok(),
            std::env::var(ENV_VCUE_GPU_POLICY_PATH).ok(),
            std::env::var("TMPDIR").ok(),
        );
        let apply = |k: &str, v: Option<&str>| match v {
            Some(s) => std::env::set_var(k, s),
            None => std::env::remove_var(k),
        };
        apply(ENV_VCUE_RESERVED_GPUS, reserved);
        apply(ENV_VCUE_GPU_POLICY_PATH, policy_path.and_then(|p| p.to_str()));
        if let Some(d) = tmpdir {
            let _ = fs::create_dir_all(d);
            std::env::set_var("TMPDIR", d);
        } else {
            std::env::remove_var("TMPDIR");
        }
        Self { _lock: lock, prev_res, prev_pol, prev_tmp }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (k, v) in [
            (ENV_VCUE_RESERVED_GPUS, &self.prev_res),
            (ENV_VCUE_GPU_POLICY_PATH, &self.prev_pol),
            ("TMPDIR", &self.prev_tmp),
        ] {
            match v {
                Some(s) => std::env::set_var(k, s),
                None => std::env::remove_var(k),
            }
        }
    }
}

fn temp_ws(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(1);
    let d = std::env::temp_dir().join(format!(
        "vcue_r20_reg_{tag}_{}_{}",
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
    for b in raw { s1 = (s1 + b as u32) % 65521; s2 = (s2 + s1) % 65521; }
    zlib.extend_from_slice(&((s2 << 16) | s1).to_be_bytes());
    let chunk = |tag: &[u8; 4], data: &[u8]| -> Vec<u8> {
        let mut out = (data.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(tag);
        out.extend_from_slice(data);
        let mut crc: u32 = 0xffff_ffff;
        for &b in tag.iter().chain(data.iter()) {
            crc ^= b as u32;
            for _ in 0..8 { crc = if (crc & 1) != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 }; }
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

fn synth_mp4_bytes(ws: &Path) -> Vec<u8> {
    let p = ws.join("sample_synth.mp4");
    if !p.is_file() {
        let spec = SynthVisualSpec {
            width: 320,
            height: 180,
            fps: 24,
            frames: 22,
            seed: 7,
            tier_style: SynthTierStyle::Draft,
            label: "r20".to_string(),
            accent_rgb: [90, 140, 200],
        };
        synthesize_shot_mp4(&p, &spec).unwrap();
    }
    fs::read(&p).unwrap()
}

struct JobEntry {
    ready_at: Instant,
    is_film: bool,
    failed_oom: bool,
}

struct R20ServerState {
    delay: Duration,
    png: Vec<u8>,
    mp4: Vec<u8>,
    history_500: bool,
    fail_once_seed: Option<u64>,
    failed_once_seeds: BTreeSet<u64>,
    submitted_ids: Vec<String>,
    jobs: BTreeMap<String, JobEntry>,
}

struct R20FakeServer {
    port: u16,
    st: Arc<Mutex<R20ServerState>>,
    stop: Arc<AtomicBool>,
}

impl R20FakeServer {
    fn start(delay: Duration, png: Vec<u8>, mp4: Vec<u8>) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert_ne!(port, 18191);
        l.set_nonblocking(true).unwrap();

        let st = Arc::new(Mutex::new(R20ServerState {
            delay,
            png,
            mp4,
            history_500: false,
            fail_once_seed: None,
            failed_once_seeds: BTreeSet::new(),
            submitted_ids: Vec::new(),
            jobs: BTreeMap::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (st2, stop2) = (Arc::clone(&st), Arc::clone(&stop));
        thread::spawn(move || {
            while !stop2.load(Ordering::SeqCst) {
                match l.accept() {
                    Ok((mut conn, _)) => {
                        let st = Arc::clone(&st2);
                        thread::spawn(move || handle_r20_conn(&mut conn, &st));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self { port, st, stop }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn post_count(&self) -> usize {
        self.st.lock().unwrap().submitted_ids.len()
    }
}

impl Drop for R20FakeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn handle_r20_conn(conn: &mut TcpStream, st: &Arc<Mutex<R20ServerState>>) {
    let _ = conn.set_read_timeout(Some(Duration::from_secs(3)));
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let he = loop {
        match conn.read(&mut tmp) {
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
            k.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buf.len() < he + cl {
        match conn.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(_) => return,
        }
    }
    let body = &buf[he..(he + cl).min(buf.len())];
    let line = h.lines().next().unwrap_or("");
    let send = |s: &mut TcpStream, code: u16, ct: &str, b: &[u8]| {
        let _ = s.write_all(
            format!(
                "HTTP/1.1 {code} OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                b.len()
            )
            .as_bytes(),
        );
        let _ = s.write_all(b);
    };

    if line.starts_with("POST /upload/image") {
        let s = String::from_utf8_lossy(body);
        let fname = s.split("filename=\"").nth(1).and_then(|x| x.split('"').next()).unwrap_or("img.png");
        send(conn, 200, "application/json", json!({ "name": fname, "subfolder": "", "type": "input" }).to_string().as_bytes());
    } else if line.starts_with("POST /prompt") {
        let v: Value = serde_json::from_slice(body).unwrap_or(json!({}));
        let pid = v["prompt_id"].as_str().unwrap_or("pid").to_string();
        let prompt = &v["prompt"];
        let is_film = prompt.get("19").is_some();
        let seed = prompt["25"]["inputs"]["seed"].as_u64().or_else(|| prompt["11"]["inputs"]["noise_seed"].as_u64()).unwrap_or(0);
        let mut g = st.lock().unwrap();
        g.submitted_ids.push(pid.clone());
        let failed_oom = g.fail_once_seed == Some(seed) && g.failed_once_seeds.insert(seed);
        let ready_at = Instant::now() + g.delay;
        if !g.jobs.get(&pid).is_some_and(|old| old.failed_oom) {
            g.jobs.insert(pid.clone(), JobEntry { ready_at, is_film, failed_oom });
        }
        send(conn, 200, "application/json", json!({ "prompt_id": pid }).to_string().as_bytes());
    } else if line.starts_with("GET /queue") {
        let now = Instant::now();
        let g = st.lock().unwrap();
        let running: Vec<Value> = g.jobs.iter().filter(|(_, e)| now < e.ready_at).map(|(id, _)| json!([0, id])).collect();
        send(conn, 200, "application/json", json!({ "queue_running": running, "queue_pending": [] }).to_string().as_bytes());
    } else if line.starts_with("GET /history/") {
        let id = line.split_whitespace().nth(1).unwrap_or("").trim_start_matches("/history/");
        let g = st.lock().unwrap();
        if g.history_500 { send(conn, 500, "text/plain", b"history 500"); return; }
        let now = Instant::now();
        let resp = match g.jobs.get(id) {
            Some(e) if now >= e.ready_at && e.failed_oom => json!({ id: { "status": { "status_str": "error", "completed": true, "messages": [["execution_error", {"exception_message": "CUDA OOM"}]] }, "outputs": {} } }),
            Some(e) if now >= e.ready_at && e.is_film => json!({ id: { "status": { "status_str": "success", "completed": true, "messages": [["execution_start", {"prompt_id": id, "timestamp": 1_735_400_000_000u64}], ["execution_success", {"prompt_id": id, "timestamp": 1_735_400_022_000u64}]] }, "outputs": { "19": { "videos": [{ "filename": "mg_film.mp4", "subfolder": "", "type": "output" }] } } } }),
            Some(e) if now >= e.ready_at => json!({ id: { "status": { "status_str": "success", "completed": true, "messages": [["execution_start", {"prompt_id": id, "timestamp": 1_735_400_000_000u64}], ["execution_success", {"prompt_id": id, "timestamp": 1_735_400_008_000u64}]] }, "outputs": { "27": { "images": [{ "filename": "mg_still.png", "subfolder": "", "type": "output" }] } } } }),
            _ => json!({}),
        };
        send(conn, 200, "application/json", resp.to_string().as_bytes());
    } else if line.starts_with("GET /view") {
        let g = st.lock().unwrap();
        if line.contains(".mp4") { send(conn, 200, "video/mp4", &g.mp4); } else { send(conn, 200, "image/png", &g.png); }
    } else {
        send(conn, 200, "application/json", br#"{"queue_running":[],"queue_pending":[]}"#);
    }
}

fn setup_ws(tag: &str, endpoint: &str, max_batch: usize) -> (PathBuf, PathBuf, PathBuf) {
    let ws = temp_ws(tag);
    create_gen09_sample_project(&ws).unwrap();
    let mut cat = ModelCatalog::default_pre_gpu();
    cat.allow_live_gpu = true;
    cat.save_atomic(ws.join(MODELS_V1_FILENAME)).unwrap();
    let pol_path = ws.join("policy.json");
    let pol = json!({
        "approved_endpoint": endpoint,
        "reserved_gpus": ["reserved-node:gpu7"],
        "max_batch_jobs": max_batch
    });
    fs::write(&pol_path, serde_json::to_string_pretty(&pol).unwrap()).unwrap();
    let tmp = ws.join("test_tmpdir");
    fs::create_dir_all(&tmp).unwrap();
    (ws, pol_path, tmp)
}

fn invoke_cli(args: &[&str]) -> CommandOutcome {
    let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
    vcue_core::commands::run_cli_outcome(&owned)
}

// =========================================================================
// R20 P1-1: Timeout fail-closed (no duplicate POST) & /history 500 keeps checkpoint
// =========================================================================

#[test]
fn r20_p1_1_timeout_stops_fail_closed_and_history_500_keeps_checkpoint() {
    let png = minimal_png([20, 40, 60]);
    let srv = R20FakeServer::start(Duration::from_millis(1600), png.clone(), Vec::new());
    let (ws, pol, tmp) = setup_ws("p1_1", &srv.url(), 10);
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&pol), Some(&tmp));

    fs::create_dir_all(ws.join("pose")).unwrap();
    let src = ws.join("pose/src.png");
    fs::write(&src, &png).unwrap();
    let jpath = ws.join("jobs.json");
    fs::write(
        &jpath,
        json!([
            {"out": "o/1.png", "make": "still", "args": {"prompt": "one", "images": [src.display().to_string()], "seed": 1}},
            {"out": "o/2.png", "make": "still", "args": {"prompt": "two", "images": [src.display().to_string()], "seed": 2}}
        ])
        .to_string(),
    )
    .unwrap();

    let ws_s = ws.display().to_string();
    let j_s = jpath.display().to_string();
    let ep_s = srv.url();

    // 1. Run with 1s max-wait while jobs take 1.6s -> must stop fail-closed after 1 POST!
    let r1 = invoke_cli(&[
        "render-batch-queue", "--root", &ws_s, "--jobs", &j_s,
        "--max-wait-secs", "1", "--retry-delay-ms", "10", "--endpoint", &ep_s,
    ]);
    assert!(!r1.ok, "timeout must fail closed");
    assert_eq!(srv.post_count(), 1, "must send at most 1 POST on timeout (not 5!)");
    let ckpt = ws.join("work/render_batch_active_gpu1.json");
    assert!(ckpt.is_file(), "checkpoint must be preserved after Uncertain timeout");

    // Wait for job 1 to finish on server, then turn on /history 500
    thread::sleep(Duration::from_millis(800));
    srv.st.lock().unwrap().history_500 = true;

    let r2 = invoke_cli(&[
        "render-batch-queue", "--root", &ws_s, "--jobs", &j_s,
        "--retry-delay-ms", "10", "--endpoint", &ep_s,
    ]);
    assert!(!r2.ok, "/history 500 must fail closed");
    assert!(ckpt.is_file(), "/history 500 must NOT delete checkpoint");
    assert_eq!(srv.post_count(), 1, "/history 500 must NOT re-submit");

    // Recover /history -> resumes job 1 + completes job 2 with exactly 2 total POSTs
    srv.st.lock().unwrap().history_500 = false;
    let r3 = invoke_cli(&[
        "render-batch-queue", "--root", &ws_s, "--jobs", &j_s,
        "--retry-delay-ms", "10", "--pause-ms", "0", "--endpoint", &ep_s,
    ]);
    assert!(r3.ok, "recovery run must succeed: {}", r3.human_text);
    assert_eq!(r3.data["report"]["resumed"], json!(1));
    assert_eq!(srv.post_count(), 2, "total POSTs across all runs must equal 2 (0 dups)");
    assert!(ws.join("o/1.png").is_file());
    assert!(ws.join("o/2.png").is_file());
    assert!(!ckpt.is_file());
}

// =========================================================================
// R20 P1-2: Changed job args after crash refuses to write stale output
// =========================================================================

#[test]
fn r20_p1_2_changed_job_args_after_crash_refuses_stale_output() {
    let png = minimal_png([9, 8, 7]);
    let srv = R20FakeServer::start(Duration::from_millis(1200), png.clone(), Vec::new());
    let (ws, pol, tmp) = setup_ws("p1_2", &srv.url(), 10);
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&pol), Some(&tmp));

    fs::create_dir_all(ws.join("pose")).unwrap();
    let src = ws.join("pose/src.png");
    fs::write(&src, &png).unwrap();
    let jpath = ws.join("jobs.json");
    fs::write(
        &jpath,
        json!([
            {"out": "o/1.png", "make": "still", "args": {"prompt": "scene one", "images": [src.display().to_string()], "seed": 1}}
        ])
        .to_string(),
    )
    .unwrap();

    let ws_s = ws.display().to_string();
    let j_s = jpath.display().to_string();
    let ep_s = srv.url();

    // Submit & time out (simulating crash leaving checkpoint for seed 1)
    let r1 = invoke_cli(&[
        "render-batch-queue", "--root", &ws_s, "--jobs", &j_s,
        "--max-wait-secs", "1", "--endpoint", &ep_s,
    ]);
    assert!(!r1.ok);
    thread::sleep(Duration::from_millis(500));

    // Modify job file: same `out`, different seed & prompt!
    fs::write(
        &jpath,
        json!([
            {"out": "o/1.png", "make": "still", "args": {"prompt": "another scene", "images": [src.display().to_string()], "seed": 2}}
        ])
        .to_string(),
    )
    .unwrap();

    let r2 = invoke_cli(&[
        "render-batch-queue", "--root", &ws_s, "--jobs", &j_s, "--endpoint", &ep_s,
    ]);
    assert!(!r2.ok, "mismatched seed/prompt must refuse stale checkpoint");
    assert!(!ws.join("o/1.png").exists(), "stale seed 1 output MUST NOT be written to o/1.png");
    assert_eq!(srv.post_count(), 1, "must not submit duplicate while mismatch unresolved");
}

// =========================================================================
// R20 P1-3: Unknown shot_id refused + interrupted registration resumes register-only
// =========================================================================

#[test]
fn r20_p1_3_bad_shot_id_refused_and_pending_register_resumes_without_gpu() {
    let png = minimal_png([11, 22, 33]);
    let srv = R20FakeServer::start(Duration::from_millis(50), png.clone(), Vec::new());
    let (ws, pol, tmp) = setup_ws("p1_3", &srv.url(), 10);
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&pol), Some(&tmp));

    fs::create_dir_all(ws.join("pose")).unwrap();
    let src = ws.join("pose/src.png");
    fs::write(&src, &png).unwrap();
    let jpath = ws.join("bad_shot.json");
    fs::write(
        &jpath,
        json!([
            {"out": "o/1.png", "make": "still", "shot_id": "gen09.typo", "args": {"prompt": "one", "images": [src.display().to_string()], "seed": 1}}
        ])
        .to_string(),
    )
    .unwrap();

    let ws_s = ws.display().to_string();
    let j_s = jpath.display().to_string();
    let ep_s = srv.url();

    // 1. Misspelled shot_id refused in --dry-run and live run with 0 POSTs & 0 files
    let dry = invoke_cli(&[
        "render-batch-queue", "--root", &ws_s, "--jobs", &j_s, "--dry-run", "--endpoint", &ep_s,
    ]);
    assert!(!dry.ok, "bad shot_id must fail --dry-run");
    let run1 = invoke_cli(&[
        "render-batch-queue", "--root", &ws_s, "--jobs", &j_s, "--retry-delay-ms", "0", "--endpoint", &ep_s,
    ]);
    assert!(!run1.ok, "bad shot_id must fail live run");
    assert_eq!(srv.post_count(), 0, "bad shot_id must send 0 POSTs");
    assert!(!ws.join("o/1.png").exists(), "bad shot_id must write 0 files");

    // 2. Interrupted between file save and ProjectV4 registration (`output_written_pending_register`)
    let good_jpath = ws.join("good_shot.json");
    fs::write(
        &good_jpath,
        json!([
            {"out": "o/reg.png", "make": "still", "shot_id": SAMPLE_SHOT1_ID, "args": {"prompt": "reg", "images": [src.display().to_string()], "seed": 7}}
        ])
        .to_string(),
    )
    .unwrap();
    let good_s = good_jpath.display().to_string();
    let dry_good = invoke_cli(&[
        "render-batch-queue", "--root", &ws_s, "--jobs", &good_s, "--dry-run", "--endpoint", &ep_s,
    ]);
    assert!(dry_good.ok, "good dry-run failed: {}", dry_good.human_text);
    let wf_sha = dry_good.data["report"]["items"][0]["workflow_sha"]
        .as_str()
        .unwrap()
        .to_string();

    // Simulate crash right after writing `o/reg.png` and saving pending-register checkpoint
    fs::create_dir_all(ws.join("o")).unwrap();
    fs::write(ws.join("o/reg.png"), &png).unwrap();
    fs::create_dir_all(ws.join("work")).unwrap();
    fs::write(
        ws.join("work/render_batch_active_gpu1.json"),
        json!({
            "out": "o/reg.png",
            "make": "still",
            "prompt_id": "already_done_pid",
            "endpoint": ep_s,
            "workflow_sha": wf_sha,
            "prompt": "reg",
            "seed": 7,
            "inputs": [],
            "role_inputs": [],
            "shot_id": SAMPLE_SHOT1_ID,
            "tier": null,
            "started_at": "2026-12-29T00:00:00Z",
            "stage": "output_written_pending_register"
        })
        .to_string(),
    )
    .unwrap();

    let (proj_before, _) = v4_workflow::load_v4_workspace(&ws).unwrap();
    let kfs_before = proj_before.shot(SAMPLE_SHOT1_ID).unwrap().first_frames.len();

    let res = invoke_cli(&[
        "render-batch-queue", "--root", &ws_s, "--jobs", &good_s, "--endpoint", &ep_s,
    ]);
    assert!(res.ok, "register-only resume failed: {}", res.human_text);
    assert_eq!(res.data["report"]["resumed"], json!(1));
    assert_eq!(srv.post_count(), 0, "register-only resume must send 0 GPU POSTs");
    assert!(!ws.join("work/render_batch_active_gpu1.json").is_file());

    let (proj_after, _) = v4_workflow::load_v4_workspace(&ws).unwrap();
    assert_eq!(
        proj_after.shot(SAMPLE_SHOT1_ID).unwrap().first_frames.len(),
        kfs_before + 1,
        "interrupted keyframe registration must complete on resume"
    );
}

// =========================================================================
// R20 P1-4: Fail-once OOM retry uses fresh prompt_id across all 3 commands
// =========================================================================

#[test]
fn r20_p1_4_fail_once_oom_retry_uses_fresh_prompt_id_across_all_three_commands() {
    let png = minimal_png([44, 55, 66]);
    let tmp_ws_for_mp4 = temp_ws("p1_4_mp4");
    let mp4 = synth_mp4_bytes(&tmp_ws_for_mp4);
    let srv = R20FakeServer::start(Duration::from_millis(80), png.clone(), mp4);
    srv.st.lock().unwrap().fail_once_seed = Some(2);

    let (ws, pol, tmp) = setup_ws("p1_4", &srv.url(), 10);
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&pol), Some(&tmp));

    fs::create_dir_all(ws.join("pose")).unwrap();
    let src = ws.join("pose/src.png");
    fs::write(&src, &png).unwrap();
    let pf = ws.join("p.txt");
    fs::write(&pf, "test film prompt").unwrap();

    // Update shot1 duration_frames to 22 (5 + 17*1) so film builder matches
    {
        let (mut proj, hist) = v4_workflow::load_v4_workspace(&ws).unwrap();
        proj.shot_mut(SAMPLE_SHOT1_ID).unwrap().duration_frames = 22;
        v4_workflow::save_v4_workspace_pair(&ws, &proj, &hist).unwrap();
    }

    let ws_s = ws.display().to_string();
    let ep_s = srv.url();

    // 1. Batch queue: seed 2 fails once (OOM), retries with a FRESH prompt_id and succeeds!
    let jpath = ws.join("retry.json");
    fs::write(
        &jpath,
        json!([
            {"out": "o/1.png", "make": "still", "args": {"prompt": "a", "images": [src.display().to_string()], "seed": 1}},
            {"out": "o/2.png", "make": "still", "args": {"prompt": "b", "images": [src.display().to_string()], "seed": 2}},
            {"out": "o/3.png", "make": "still", "args": {"prompt": "c", "images": [src.display().to_string()], "seed": 3}}
        ])
        .to_string(),
    )
    .unwrap();
    let j_s = jpath.display().to_string();
    let b = invoke_cli(&[
        "render-batch-queue", "--root", &ws_s, "--jobs", &j_s,
        "--retry-delay-ms", "10", "--pause-ms", "0", "--endpoint", &ep_s,
    ]);
    assert!(b.ok, "batch fail-once retry must succeed: {}", b.human_text);
    assert!(ws.join("o/1.png").is_file() && ws.join("o/2.png").is_file() && ws.join("o/3.png").is_file());

    // 2. live-gpu-still: seed 2 fails once, second identical call mints fresh prompt_id and succeeds!
    srv.st.lock().unwrap().failed_once_seeds.clear();
    let s1 = invoke_cli(&[
        "live-gpu-still", "--root", &ws_s, "--shot", SAMPLE_SHOT1_ID,
        "--image", "pose/src.png", "--prompt", "x", "--seed", "2",
        "--confirm-single-click", "--endpoint", &ep_s,
    ]);
    assert!(!s1.ok, "first still attempt must fail OOM");
    let s2 = invoke_cli(&[
        "live-gpu-still", "--root", &ws_s, "--shot", SAMPLE_SHOT1_ID,
        "--image", "pose/src.png", "--prompt", "x", "--seed", "2",
        "--confirm-single-click", "--endpoint", &ep_s,
    ]);
    assert!(s2.ok, "second still attempt must use fresh prompt_id and succeed: {}", s2.human_text);

    // 3. live-gpu-shot: seed 2 fails once, second identical call mints fresh prompt_id and succeeds!
    srv.st.lock().unwrap().failed_once_seeds.clear();
    let pf_s = pf.display().to_string();
    let f1 = invoke_cli(&[
        "live-gpu-shot", "--root", &ws_s, "--shot", SAMPLE_SHOT1_ID,
        "--first", "pose/src.png", "--prompt-file", &pf_s, "--seed", "2", "--steps", "4",
        "--confirm-single-click", "--endpoint", &ep_s,
    ]);
    assert!(!f1.ok, "first film attempt must fail OOM");
    let f2 = invoke_cli(&[
        "live-gpu-shot", "--root", &ws_s, "--shot", SAMPLE_SHOT1_ID,
        "--first", "pose/src.png", "--prompt-file", &pf_s, "--seed", "2", "--steps", "4",
        "--confirm-single-click", "--endpoint", &ep_s,
    ]);
    assert!(f2.ok, "second film attempt must use fresh prompt_id and succeed: {}", f2.human_text);

    // Verify every single submitted prompt_id was unique
    let ids = srv.st.lock().unwrap().submitted_ids.clone();
    let uniq: BTreeSet<String> = ids.iter().cloned().collect();
    assert_eq!(ids.len(), uniq.len(), "every new submission/retry must mint a unique prompt_id");
}

// =========================================================================
// R20 P1-5 & P2-1/2: --dryrun typo, chained --dry-run, strict job args validation
// =========================================================================

#[test]
fn r20_p1_5_and_p2_unknown_flag_chained_dry_run_and_strict_job_args() {
    let png = minimal_png([70, 80, 90]);
    let srv = R20FakeServer::start(Duration::from_millis(20), png.clone(), Vec::new());
    let (ws, pol, tmp) = setup_ws("p2_gates", &srv.url(), 10);
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&pol), Some(&tmp));

    fs::create_dir_all(ws.join("pose")).unwrap();
    fs::write(ws.join("pose/1.png"), &png).unwrap();
    let ws_s = ws.display().to_string();
    let ep_s = srv.url();

    // 1. Chained --write-jobs list passes render-batch-queue --dry-run AND real run!
    let chain_j = ws.join("jobs_chain.json");
    let chain_s = chain_j.display().to_string();
    let wj = invoke_cli(&[
        "live-gpu-still", "--root", &ws_s, "--write-jobs", &chain_s,
        "--spec", "a|1|the hat", "--spec", "b|a|the coat",
    ]);
    assert!(wj.ok, "write-jobs failed: {}", wj.human_text);

    // Typo `--dryrun` MUST exit 2 with 0 POSTs
    let typo = invoke_cli(&[
        "render-batch-queue", "--root", &ws_s, "--jobs", &chain_s, "--dryrun", "--endpoint", &ep_s,
    ]);
    assert_eq!(typo.exit_code, 2, "--dryrun typo must exit 2");
    assert_eq!(srv.post_count(), 0);

    // Real `--dry-run` on chained list MUST pass with 0 POSTs
    let dry = invoke_cli(&[
        "render-batch-queue", "--root", &ws_s, "--jobs", &chain_s, "--dry-run", "--endpoint", &ep_s,
    ]);
    assert!(dry.ok, "chained --dry-run must pass: {}", dry.human_text);
    assert_eq!(srv.post_count(), 0);

    // 2. Bad job content: vcue_new.json, w overflow, unknown key `sede`, film steps=6
    let src_s = ws.join("pose/1.png").display().to_string();
    let bad_jobs = [
        json!([{"out": "vcue_new.json", "make": "still", "args": {"prompt": "x", "images": [src_s], "seed": 5}}]),
        json!([{"out": "o/big.png", "make": "still", "args": {"prompt": "x", "images": [src_s], "seed": 5, "w": 4294967297u64}}]),
        json!([{"out": "o/typo.png", "make": "still", "args": {"prompt": "x", "images": [src_s], "seed": 5, "sede": 3}}]),
        json!([{"out": "o/s6.mp4", "make": "film", "args": {"prompt": "x", "seed": 5, "w": 672, "h": 384, "n": 22, "steps": 6}}]),
    ];
    for (idx, bj) in bad_jobs.iter().enumerate() {
        let p = ws.join(format!("bad_{idx}.json"));
        fs::write(&p, bj.to_string()).unwrap();
        let ps = p.display().to_string();
        let r = invoke_cli(&[
            "render-batch-queue", "--root", &ws_s, "--jobs", &ps,
            "--retry-delay-ms", "0", "--endpoint", &ep_s,
        ]);
        assert!(!r.ok, "bad job #{idx} must fail");
    }
    assert!(!ws.join("vcue_new.json").exists());
    assert_eq!(srv.post_count(), 0, "all invalid batch jobs must send 0 POSTs");
}

// =========================================================================
// R20 P2-3 & P2-4: Shared $TMPDIR/g9/gpu1.lock & TMPDIR required
// =========================================================================

#[test]
fn r20_p2_shared_gpu_lock_blocks_live_shot_and_still_and_requires_tmpdir() {
    let png = minimal_png([1, 2, 3]);
    let srv = R20FakeServer::start(Duration::from_millis(30), png.clone(), Vec::new());
    let (ws, pol, tmp) = setup_ws("p2_lock", &srv.url(), 10);
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&pol), Some(&tmp));

    fs::create_dir_all(ws.join("pose")).unwrap();
    fs::write(ws.join("pose/src.png"), &png).unwrap();
    let ws_s = ws.display().to_string();
    let ep_s = srv.url();

    // 1. Hold `$TMPDIR/g9/gpu1.lock` -> live-gpu-still and live-gpu-shot MUST refuse immediately (0 POSTs)
    let hold = GpuMachineLock::acquire_for_machine("gpu1").unwrap();
    let st_blocked = invoke_cli(&[
        "live-gpu-still", "--root", &ws_s, "--shot", SAMPLE_SHOT1_ID,
        "--image", "pose/src.png", "--prompt", "x", "--seed", "9",
        "--confirm-single-click", "--endpoint", &ep_s,
    ]);
    assert!(!st_blocked.ok, "live-gpu-still must fail while gpu1.lock is held");
    let sh_blocked = invoke_cli(&[
        "live-gpu-shot", "--root", &ws_s, "--shot", SAMPLE_SHOT1_ID,
        "--confirm-single-click", "--endpoint", &ep_s,
    ]);
    assert!(!sh_blocked.ok, "live-gpu-shot must fail while gpu1.lock is held");
    assert_eq!(srv.post_count(), 0, "0 POSTs while gpu1.lock is held");
    drop(hold);

    // 2. Unset TMPDIR -> batch queue, still, and shot ALL refuse (no silent fallback)
    std::env::remove_var("TMPDIR");
    let jpath = ws.join("j1.json");
    fs::write(
        &jpath,
        json!([{"out": "o/1.png", "make": "still", "args": {"prompt": "x", "images": [ws.join("pose/src.png").display().to_string()], "seed": 1}}])
            .to_string(),
    )
    .unwrap();
    let j_s = jpath.display().to_string();
    let b_no_tmp = invoke_cli(&[
        "render-batch-queue", "--root", &ws_s, "--jobs", &j_s, "--endpoint", &ep_s,
    ]);
    assert!(!b_no_tmp.ok, "render-batch-queue must refuse unset TMPDIR");
    let s_no_tmp = invoke_cli(&[
        "live-gpu-still", "--root", &ws_s, "--shot", SAMPLE_SHOT1_ID,
        "--image", "pose/src.png", "--prompt", "x", "--seed", "9",
        "--confirm-single-click", "--endpoint", &ep_s,
    ]);
    assert!(!s_no_tmp.ok, "live-gpu-still must refuse unset TMPDIR");
    assert_eq!(srv.post_count(), 0);
}

#[test]
fn r23_p2_deleted_shot_during_film_render_preserves_mp4_in_work_and_clears_active() {
    let png = minimal_png([2, 3, 4]);
    let mp4_bytes = synth_mp4_bytes(&temp_ws("r23_mp4"));
    let srv = R20FakeServer::start(Duration::from_millis(850), png.clone(), mp4_bytes.clone());
    let (ws, pol, tmp) = setup_ws("r23_del_film", &srv.url(), 10);
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&pol), Some(&tmp));
    {
        let (mut proj, hist) = v4_workflow::load_v4_workspace(&ws).unwrap();
        for s in &mut proj.shots { s.duration_frames = 22; }
        v4_workflow::save_v4_workspace_pair(&ws, &proj, &hist).unwrap();
    }
    fs::create_dir_all(ws.join("pose")).unwrap();
    fs::write(ws.join("pose/src.png"), &png).unwrap();
    let pf = ws.join("p.txt");
    fs::write(&pf, "test film").unwrap();
    let ws_del = ws.clone();
    let deleter = thread::spawn(move || {
        thread::sleep(Duration::from_millis(250));
        let pp = ws_del.join("vcue_project.json");
        let mut p: Value = serde_json::from_str(&fs::read_to_string(&pp).unwrap()).unwrap();
        p["shots"].as_array_mut().unwrap().retain(|s| s["id"].as_str() != Some(SAMPLE_SHOT1_ID));
        p["takes"].as_array_mut().unwrap().retain(|t| t["shot_id"].as_str() != Some(SAMPLE_SHOT1_ID));
        p["chapter"]["shot_ids"].as_array_mut().unwrap().retain(|id| id.as_str() != Some(SAMPLE_SHOT1_ID));
        p["chapter"]["bgm_regions"] = json!([]);
        fs::write(&pp, serde_json::to_string_pretty(&p).unwrap()).unwrap();
    });
    let (ws_s, pf_s, ep_s) = (ws.display().to_string(), pf.display().to_string(), srv.url());
    let res = invoke_cli(&["live-gpu-shot", "--root", &ws_s, "--shot", SAMPLE_SHOT1_ID, "--prompt-file", &pf_s, "--seed", "1", "--steps", "4", "--first", "pose/src.png", "--confirm-single-click", "--endpoint", &ep_s]);
    deleter.join().unwrap();
    assert!(!res.ok, "deleted shot film render must return error");
    assert!(!ws.join(LIVE_GPU_ACTIVE_REL_PATH).is_file(), "active record must be cleared");
    let orphans: Vec<PathBuf> = fs::read_dir(ws.join("work")).unwrap().flatten().map(|e| e.path())
        .filter(|p| p.file_name().and_then(|s| s.to_str()).is_some_and(|n| n.starts_with("orphan_film_") && n.ends_with(".mp4")))
        .collect();
    assert_eq!(orphans.len(), 1, "must preserve generated MP4 under work/");
    assert_eq!(fs::read(&orphans[0]).unwrap(), mp4_bytes);
    assert!(res.human_text.contains(&orphans[0].display().to_string()), "error must report orphan MP4 path: {}", res.human_text);
    let next = invoke_cli(&["live-gpu-shot", "--root", &ws_s, "--shot", SAMPLE_SHOT2_ID, "--prompt-file", &pf_s, "--seed", "1", "--steps", "4", "--first", "pose/src.png", "--confirm-single-click", "--endpoint", &ep_s]);
    assert!(next.ok, "subsequent shot film render must not be blocked: {}", next.human_text);
}
