//! Regression tests for R19 Order 2 review findings (P1-1, P1-2, P1-3, P2):
//! - P1-1: `--out` / `--write-jobs` overwrite refusal, `.png`/`.json` extension enforcement,
//!   protected workspace paths (`vcue_*.json`, `work/`, `media/`), input==output refusal, and
//!   non-overwriting mid-render collision preservation.
//! - P1-2: `live-gpu-still` crash/timeout resume with `--out` & `--shot` matching,
//!   `live-gpu-still --discard-active`, and deleted-shot PNG preservation under `work/` + lock clear.
//! - P1-3: Mutual exclusion of `--prompt-file`/`--change`/`--prompt`, strict `--style`, unknown
//!   flags (`--imge`), and `u32::try_from` overflow rejection (`--width`/`--height`/`--gpu`).
//! - P2: Relative `--root` absolutization (`--write-jobs`) and `--write-jobs` `--style`/`--seed`/`--start-seed`.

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
    prev_res: Option<String>,
    prev_pol: Option<String>,
    prev_tmp: Option<String>,
    prev_cwd: Option<PathBuf>,
}

impl EnvGuard {
    fn set(reserved: Option<&str>, policy_path: Option<&Path>) -> Self {
        let lock = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let prev_res = std::env::var(ENV_VCUE_RESERVED_GPUS).ok();
        let prev_pol = std::env::var(ENV_VCUE_GPU_POLICY_PATH).ok();
        let prev_tmp = std::env::var("TMPDIR").ok();
        let td = std::env::temp_dir().join(format!("vcue_t_r19_{}", std::process::id()));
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
        Self { _lock: lock, prev_res, prev_pol, prev_tmp, prev_cwd: None }
    }

    fn set_cwd(&mut self, dir: &Path) {
        if self.prev_cwd.is_none() {
            self.prev_cwd = std::env::current_dir().ok();
        }
        std::env::set_current_dir(dir).unwrap();
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        if let Some(ref d) = self.prev_cwd {
            let _ = std::env::set_current_dir(d);
        }
        match &self.prev_res {
            Some(v) => std::env::set_var(ENV_VCUE_RESERVED_GPUS, v),
            None => std::env::remove_var(ENV_VCUE_RESERVED_GPUS),
        }
        match &self.prev_pol {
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
        "vcue_r19_reg_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn minimal_png(rgb: [u8; 3]) -> Vec<u8> {
    let mut raw_scanline = vec![0u8, rgb[0], rgb[1], rgb[2]];
    let mut zlib = vec![0x78, 0x01, 0x01];
    let len = raw_scanline.len() as u16;
    zlib.extend_from_slice(&len.to_le_bytes());
    zlib.extend_from_slice(&(!len).to_le_bytes());
    zlib.append(&mut raw_scanline);
    let (mut s1, mut s2) = (1u32, 0u32);
    for b in [0u8, rgb[0], rgb[1], rgb[2]] {
        s1 = (s1 + b as u32) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    zlib.extend_from_slice(&((s2 << 16) | s1).to_be_bytes());
    fn chunk(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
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
    }
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&1u32.to_be_bytes());
    ihdr.extend_from_slice(&1u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    png.extend_from_slice(&chunk(b"IHDR", &ihdr));
    png.extend_from_slice(&chunk(b"IDAT", &zlib));
    png.extend_from_slice(&chunk(b"IEND", &[]));
    png
}

struct DelayedStillServerState {
    delay: Duration,
    png: Vec<u8>,
    prompts_submitted: usize,
    jobs: BTreeMap<String, Instant>,
}

struct DelayedStillServer {
    port: u16,
    st: Arc<Mutex<DelayedStillServerState>>,
    stop: Arc<AtomicBool>,
}

impl DelayedStillServer {
    fn start(delay: Duration, png: Vec<u8>) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert_ne!(port, 18191);
        l.set_nonblocking(true).unwrap();

        let st = Arc::new(Mutex::new(DelayedStillServerState {
            delay,
            png,
            prompts_submitted: 0,
            jobs: BTreeMap::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (st2, stop2) = (Arc::clone(&st), Arc::clone(&stop));
        thread::spawn(move || {
            while !stop2.load(Ordering::SeqCst) {
                match l.accept() {
                    Ok((mut conn, _)) => {
                        let st = Arc::clone(&st2);
                        thread::spawn(move || handle_conn(&mut conn, &st));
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

    fn submitted(&self) -> usize {
        self.st.lock().unwrap().prompts_submitted
    }
}

impl Drop for DelayedStillServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn handle_conn(conn: &mut TcpStream, st: &Arc<Mutex<DelayedStillServerState>>) {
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
        let body_str = String::from_utf8_lossy(body);
        let fname = body_str
            .split("filename=\"")
            .nth(1)
            .and_then(|s| s.split('"').next())
            .unwrap_or("still.png")
            .to_string();
        send(
            conn,
            200,
            "application/json",
            json!({ "name": fname, "subfolder": "", "type": "input" })
                .to_string()
                .as_bytes(),
        );
    } else if line.starts_with("POST /prompt") {
        let v: Value = serde_json::from_slice(body).unwrap_or(json!({}));
        let pid = v["prompt_id"].as_str().unwrap_or("still_pid").to_string();
        let mut g = st.lock().unwrap();
        g.prompts_submitted += 1;
        let ready_at = Instant::now() + g.delay;
        g.jobs.insert(pid.clone(), ready_at);
        send(
            conn,
            200,
            "application/json",
            json!({ "prompt_id": pid }).to_string().as_bytes(),
        );
    } else if line.starts_with("GET /queue") {
        let now = Instant::now();
        let g = st.lock().unwrap();
        let running: Vec<Value> = g
            .jobs
            .iter()
            .filter(|(_, &ready_at)| now < ready_at)
            .map(|(id, _)| json!([0, id]))
            .collect();
        send(
            conn,
            200,
            "application/json",
            json!({ "queue_running": running, "queue_pending": [] })
                .to_string()
                .as_bytes(),
        );
    } else if line.starts_with("GET /history/") {
        let id = line
            .split_whitespace()
            .nth(1)
            .unwrap_or("")
            .trim_start_matches("/history/");
        let now = Instant::now();
        let done = st
            .lock()
            .unwrap()
            .jobs
            .get(id)
            .map(|&ready_at| now >= ready_at)
            .unwrap_or(false);
        let resp = if done {
            json!({
                &*id: {
                    "status": { "status_str": "success", "completed": true, "messages": [["execution_start", {"prompt_id": &*id, "timestamp": 1_735_400_000_000u64}], ["execution_success", {"prompt_id": &*id, "timestamp": 1_735_400_006_500u64}]] },
                    "outputs": {
                        "27": {
                            "images": [{ "filename": "mg_still_00001.png", "subfolder": "", "type": "output" }]
                        }
                    }
                }
            })
        } else {
            json!({})
        };
        send(conn, 200, "application/json", resp.to_string().as_bytes());
    } else if line.starts_with("GET /view") {
        let png = st.lock().unwrap().png.clone();
        send(conn, 200, "image/png", &png);
    } else {
        send(
            conn,
            200,
            "application/json",
            br#"{"queue_running":[],"queue_pending":[]}"#,
        );
    }
}

fn setup_ws(tag: &str) -> (PathBuf, PathBuf) {
    let ws = temp_ws(tag);
    create_gen09_sample_project(&ws).unwrap();
    let mut cat = ModelCatalog::default_pre_gpu();
    cat.allow_live_gpu = true;
    cat.save_atomic(ws.join(MODELS_V1_FILENAME)).unwrap();
    let missing_policy = ws.join("missing.json");
    (ws, missing_policy)
}

fn active_path(ws: &Path) -> PathBuf {
    ws.join(LIVE_GPU_ACTIVE_REL_PATH)
}

fn invoke_cli(args: &[&str]) -> CommandOutcome {
    let slice = if args.first() == Some(&"vcue") {
        &args[1..]
    } else {
        args
    };
    let owned: Vec<String> = slice.iter().map(|s| (*s).to_string()).collect();
    vcue_core::commands::run_cli_outcome(&owned)
}

// =========================================================================
// R19 P1-1: `--out` and `--write-jobs` overwrite & protected-path refusal
// =========================================================================

#[test]
fn r19_p1_1_refuses_overwrite_protected_paths_bad_ext_and_input_collision() {
    let (ws, missing) = setup_ws("p1_1");
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));
    let srv = DelayedStillServer::start(Duration::from_millis(50), minimal_png([12, 34, 56]));

    fs::create_dir_all(ws.join("pose")).unwrap();
    let src_png = ws.join("pose/src.png");
    let src_bytes = minimal_png([99, 88, 77]);
    fs::write(&src_png, &src_bytes).unwrap();
    let src_sha = sha256_file(&src_png).unwrap();
    let proj_sha = sha256_file(&ws.join("vcue_project.json")).unwrap();

    let ws_s = ws.display().to_string();
    let ep_s = srv.url();
    let src_s = src_png.display().to_string();

    // 1. `--out vcue_project.json` refused before submission; project file untouched
    let r = invoke_cli(&[
        "vcue", "live-gpu-still", "--root", &ws_s, "--confirm-single-click",
        "--out", "vcue_project.json", "--image", &src_s, "--change", "x",
        "--endpoint", &ep_s,
    ]);
    assert!(!r.ok, "must refuse --out vcue_project.json");
    assert_eq!(sha256_file(&ws.join("vcue_project.json")).unwrap(), proj_sha);

    // 2. `--out` equals input image refused; input image untouched
    let r = invoke_cli(&[
        "vcue", "live-gpu-still", "--root", &ws_s, "--confirm-single-click",
        "--out", "pose/src.png", "--image", "pose/src.png", "--change", "x",
        "--endpoint", &ep_s,
    ]);
    assert!(!r.ok, "must refuse --out == --image");
    assert_eq!(sha256_file(&src_png).unwrap(), src_sha);

    // 3. Protected workspace dirs (`work/`, `media/`) refused even when file is brand new
    for bad_out in ["work/new_still.png", "media/new_still.png", "pose/not_png.jpg"] {
        let r = invoke_cli(&[
            "vcue", "live-gpu-still", "--root", &ws_s, "--confirm-single-click",
            "--out", bad_out, "--image", &src_s, "--change", "x",
            "--endpoint", &ep_s,
        ]);
        assert!(!r.ok, "must refuse --out {bad_out}");
    }

    // 4. `--write-jobs` refuses vcue_*.json (existing & new), work/, media/, non-.json, existing .json
    fs::create_dir_all(ws.join("jobs")).unwrap();
    let existing_jobs = ws.join("jobs/existing.json");
    fs::write(&existing_jobs, "[\"sentinel\"]").unwrap();
    for bad_jobs in [
        "vcue_project.json",
        "vcue_brand_new.json",
        "work/jobs.json",
        "media/jobs.json",
        "jobs/bad.txt",
        "jobs/existing.json",
    ] {
        let r = invoke_cli(&[
            "vcue", "live-gpu-still", "--root", &ws_s,
            "--write-jobs", bad_jobs,
            "--spec", "out1|src|change hat",
        ]);
        assert!(!r.ok, "must refuse --write-jobs {bad_jobs}");
    }
    assert_eq!(sha256_file(&ws.join("vcue_project.json")).unwrap(), proj_sha);
    assert_eq!(fs::read_to_string(&existing_jobs).unwrap(), "[\"sentinel\"]");
    assert_eq!(srv.submitted(), 0, "0 prompts must be submitted on refused paths");
}

#[test]
fn r19_p1_1_mid_render_out_collision_preserves_both_files_and_clears_active() {
    let (ws, missing) = setup_ws("p1_1_race");
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));
    let rendered_png = minimal_png([1, 2, 3]);
    let srv = DelayedStillServer::start(Duration::from_millis(900), rendered_png.clone());

    fs::create_dir_all(ws.join("pose")).unwrap();
    let src_png = ws.join("pose/src.png");
    fs::write(&src_png, minimal_png([40, 50, 60])).unwrap();
    let dest_png = ws.join("pose/raced.png");

    let dest_clone = dest_png.clone();
    let sentinel = minimal_png([250, 240, 230]);
    let sentinel_clone = sentinel.clone();
    let racer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(250));
        fs::write(&dest_clone, &sentinel_clone).unwrap();
    });

    let ws_s = ws.display().to_string();
    let ep_s = srv.url();
    let r = invoke_cli(&[
        "vcue", "live-gpu-still", "--root", &ws_s, "--confirm-single-click",
        "--out", "pose/raced.png", "--image", "pose/src.png", "--change", "x",
        "--endpoint", &ep_s,
    ]);
    racer.join().unwrap();

    assert!(!r.ok, "collision must report error rather than silently overwriting");
    assert_eq!(
        fs::read(&dest_png).unwrap(),
        sentinel,
        "pre-existing raced file must NOT be overwritten"
    );
    assert!(
        !active_path(&ws).is_file(),
        "live_gpu_active.json must be cleared after preserving collided render"
    );
    // Find the preserved PNG reported in error message
    let preserved: Vec<PathBuf> = fs::read_dir(ws.join("pose"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|s| s.to_str())
                .map(|n| n.starts_with("raced_preserved_") && n.ends_with(".png"))
                .unwrap_or(false)
        })
        .collect();
    assert_eq!(preserved.len(), 1, "must preserve generated PNG under alternate name");
    assert_eq!(fs::read(&preserved[0]).unwrap(), rendered_png);
    assert!(
        r.human_text.contains(&preserved[0].display().to_string()),
        "error message must report preserved path: {}",
        r.human_text
    );
}

// =========================================================================
// R19 P1-2: Timeout resume, --out mismatch refusal, --discard-active, deleted shot
// =========================================================================

#[test]
fn r19_p1_2_timeout_resume_out_mismatch_and_discard_active_on_still() {
    let (ws, missing) = setup_ws("p1_2_resume");
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));
    let srv = DelayedStillServer::start(Duration::from_millis(1600), minimal_png([77, 88, 99]));

    fs::create_dir_all(ws.join("pose")).unwrap();
    let src_png = ws.join("pose/src.png");
    fs::write(&src_png, minimal_png([10, 20, 30])).unwrap();
    let ws_s = ws.display().to_string();
    let ep_s = srv.url();

    // 1. Timeout after 1s while server needs 1.6s -> keeps work/live_gpu_active.json
    let first = invoke_cli(&[
        "vcue", "live-gpu-still", "--root", &ws_s, "--confirm-single-click",
        "--out", "pose/out_a.png", "--image", "pose/src.png", "--change", "coat",
        "--seed", "1", "--max-wait-secs", "1", "--endpoint", &ep_s,
    ]);
    assert!(!first.ok, "1s max-wait must time out while server takes 1.6s");
    assert!(active_path(&ws).is_file(), "active record must remain after timeout");
    assert_eq!(srv.submitted(), 1);

    // Wait for server job to finish
    thread::sleep(Duration::from_millis(800));

    // 2. Different --out (`pose/out_b.png`) MUST be refused even though seed/prompt/image match!
    let wrong_out = invoke_cli(&[
        "vcue", "live-gpu-still", "--root", &ws_s, "--confirm-single-click",
        "--out", "pose/out_b.png", "--image", "pose/src.png", "--change", "coat",
        "--seed", "1", "--endpoint", &ep_s,
    ]);
    assert!(!wrong_out.ok, "different --out must NOT resume previous still job");
    assert!(
        wrong_out.human_text.contains("--discard-active"),
        "mismatch error must mention --discard-active: {}",
        wrong_out.human_text
    );
    assert_eq!(srv.submitted(), 1, "mismatch must not submit a second prompt");

    // 3. Exact same request resumes & downloads without re-submitting
    let resumed = invoke_cli(&[
        "vcue", "live-gpu-still", "--root", &ws_s, "--confirm-single-click",
        "--out", "pose/out_a.png", "--image", "pose/src.png", "--change", "coat",
        "--seed", "1", "--endpoint", &ep_s,
    ]);
    assert!(resumed.ok, "identical retry must resume: {}", resumed.human_text);
    assert_eq!(resumed.data["report"]["resumed_existing_job"], json!(true));
    assert!(ws.join("pose/out_a.png").is_file());
    assert!(!active_path(&ws).is_file());
    assert_eq!(srv.submitted(), 1, "resume must send 0 additional prompts");

    // 4. `live-gpu-still --discard-active --confirm-single-click` clears a stuck active record
    let dummy_active = json!({
        "prompt_id": "stuck_still_99",
        "shot_id": SAMPLE_SHOT1_ID,
        "tier": "still",
        "endpoint": ep_s,
        "started_at": "2026-12-29T00:00:00Z",
        "pid": 1,
        "submission_state": "submission_uncertain",
        "prompt": "x",
        "seed": 1
    });
    fs::create_dir_all(ws.join("work")).unwrap();
    fs::write(active_path(&ws), dummy_active.to_string()).unwrap();

    let disc = invoke_cli(&[
        "vcue", "live-gpu-still", "--root", &ws_s,
        "--confirm-single-click", "--discard-active",
    ]);
    assert!(disc.ok, "--discard-active on still must succeed: {}", disc.human_text);
    assert_eq!(disc.data["discarded"], json!(true));
    assert!(!active_path(&ws).is_file());
}

#[test]
fn r19_p1_2_deleted_shot_during_still_render_preserves_png_in_work_and_clears_active() {
    let (ws, missing) = setup_ws("p1_2_del");
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));
    let rendered_png = minimal_png([111, 222, 33]);
    let srv = DelayedStillServer::start(Duration::from_millis(900), rendered_png.clone());

    fs::create_dir_all(ws.join("pose")).unwrap();
    fs::write(ws.join("pose/src.png"), minimal_png([5, 6, 7])).unwrap();
    let ws_s = ws.display().to_string();
    let ep_s = srv.url();

    // Delete SAMPLE_SHOT1_ID from vcue_project.json while render is running
    let ws_del = ws.clone();
    let deleter = thread::spawn(move || {
        thread::sleep(Duration::from_millis(250));
        let proj_path = ws_del.join("vcue_project.json");
        let mut proj: Value = serde_json::from_str(&fs::read_to_string(&proj_path).unwrap()).unwrap();
        proj["shots"]
            .as_array_mut()
            .unwrap()
            .retain(|s| s["id"].as_str() != Some(SAMPLE_SHOT1_ID));
        proj["takes"]
            .as_array_mut()
            .unwrap()
            .retain(|t| t["shot_id"].as_str() != Some(SAMPLE_SHOT1_ID));
        proj["chapter"]["shot_ids"]
            .as_array_mut()
            .unwrap()
            .retain(|id| id.as_str() != Some(SAMPLE_SHOT1_ID));
        proj["chapter"]["bgm_regions"] = json!([]);
        fs::write(&proj_path, serde_json::to_string_pretty(&proj).unwrap()).unwrap();
    });

    let res = invoke_cli(&[
        "vcue", "live-gpu-still", "--root", &ws_s, "--confirm-single-click",
        "--shot", SAMPLE_SHOT1_ID, "--image", "pose/src.png", "--change", "x",
        "--seed", "2", "--endpoint", &ep_s,
    ]);
    deleter.join().unwrap();

    assert!(!res.ok, "deleted shot must return error");
    assert!(
        !active_path(&ws).is_file(),
        "live_gpu_active.json must be cleared when shot was deleted"
    );
    let orphans: Vec<PathBuf> = fs::read_dir(ws.join("work"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|s| s.to_str())
                .map(|n| n.starts_with("orphan_still_") && n.ends_with(".png"))
                .unwrap_or(false)
        })
        .collect();
    assert_eq!(orphans.len(), 1, "must preserve rendered PNG under work/");
    assert_eq!(fs::read(&orphans[0]).unwrap(), rendered_png);
    assert!(
        res.human_text.contains(&orphans[0].display().to_string()),
        "error message must report preserved work/ path: {}",
        res.human_text
    );

    // Subsequent render for another shot succeeds immediately without --discard-active
    let next = invoke_cli(&[
        "vcue", "live-gpu-still", "--root", &ws_s, "--confirm-single-click",
        "--shot", SAMPLE_SHOT2_ID, "--image", "pose/src.png", "--change", "x",
        "--seed", "3", "--endpoint", &ep_s,
    ]);
    assert!(next.ok, "subsequent shot render must not be blocked: {}", next.human_text);
}

// =========================================================================
// R19 P1-3: Prompt source mutual exclusion, strict --style, --imge, u32 overflow
// =========================================================================

#[test]
fn r19_p1_3_refuses_conflicting_prompt_flags_style_typo_unknown_flag_and_u32_overflow() {
    let (ws, missing) = setup_ws("p1_3");
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));
    fs::create_dir_all(ws.join("pose")).unwrap();
    fs::write(ws.join("pose/src.png"), minimal_png([1, 1, 1])).unwrap();
    let pf = ws.join("pf.txt");
    fs::write(&pf, "FULL PROMPT FROM FILE").unwrap();

    let ws_s = ws.display().to_string();
    let pf_s = pf.display().to_string();
    let ep = "http://127.0.0.1:28194";

    let bad_cases: Vec<Vec<&str>> = vec![
        // --prompt-file + --change
        vec!["vcue", "live-gpu-still", "--root", &ws_s, "--confirm-single-click", "--dry-run", "--shot", SAMPLE_SHOT1_ID, "--image", "pose/src.png", "--prompt-file", &pf_s, "--change", "hat", "--endpoint", ep],
        // --prompt + --change
        vec!["vcue", "live-gpu-still", "--root", &ws_s, "--confirm-single-click", "--dry-run", "--shot", SAMPLE_SHOT1_ID, "--image", "pose/src.png", "--prompt", "whole", "--change", "hat", "--endpoint", ep],
        // --prompt-file + --prompt
        vec!["vcue", "live-gpu-still", "--root", &ws_s, "--confirm-single-click", "--dry-run", "--shot", SAMPLE_SHOT1_ID, "--image", "pose/src.png", "--prompt-file", &pf_s, "--prompt", "whole", "--endpoint", ep],
        // --style typo
        vec!["vcue", "live-gpu-still", "--root", &ws_s, "--confirm-single-click", "--dry-run", "--shot", SAMPLE_SHOT1_ID, "--image", "pose/src.png", "--change", "x", "--style", "natrual", "--endpoint", ep],
        // --style with --prompt
        vec!["vcue", "live-gpu-still", "--root", &ws_s, "--confirm-single-click", "--dry-run", "--shot", SAMPLE_SHOT1_ID, "--image", "pose/src.png", "--prompt", "whole", "--style", "natural", "--endpoint", ep],
        // unknown flag --imge
        vec!["vcue", "live-gpu-still", "--root", &ws_s, "--confirm-single-click", "--dry-run", "--shot", SAMPLE_SHOT1_ID, "--image", "pose/src.png", "--imge", "pose/src.png", "--change", "x", "--endpoint", ep],
        // u32 overflow on --width, --height, --gpu
        vec!["vcue", "live-gpu-still", "--root", &ws_s, "--confirm-single-click", "--dry-run", "--shot", SAMPLE_SHOT1_ID, "--image", "pose/src.png", "--change", "x", "--width", "4294967297", "--endpoint", ep],
        vec!["vcue", "live-gpu-still", "--root", &ws_s, "--confirm-single-click", "--dry-run", "--shot", SAMPLE_SHOT1_ID, "--image", "pose/src.png", "--change", "x", "--height", "4294967297", "--endpoint", ep],
        vec!["vcue", "live-gpu-still", "--root", &ws_s, "--confirm-single-click", "--dry-run", "--shot", SAMPLE_SHOT1_ID, "--image", "pose/src.png", "--change", "x", "--gpu", "4294967298", "--endpoint", ep],
        // width 0
        vec!["vcue", "live-gpu-still", "--root", &ws_s, "--confirm-single-click", "--dry-run", "--shot", SAMPLE_SHOT1_ID, "--image", "pose/src.png", "--change", "x", "--width", "0", "--endpoint", ep],
    ];
    for argv in bad_cases {
        let r = invoke_cli(&argv);
        assert_eq!(r.exit_code, 2, "must exit 2 for {:?}, got: {:?}", argv, r);
    }

    // Batch queue --gpu u32 overflow also exits 2
    fs::create_dir_all(ws.join("jobs")).unwrap();
    let jpath = ws.join("jobs/b.json");
    fs::write(&jpath, "[]").unwrap();
    let jpath_s = jpath.display().to_string();
    let br = invoke_cli(&[
        "vcue", "render-batch-queue", "--root", &ws_s, "--dry-run",
        "--jobs", &jpath_s, "--gpu", "4294967298",
    ]);
    assert_eq!(br.exit_code, 2, "batch --gpu overflow must exit 2: {}", br.human_text);
}

// =========================================================================
// R19 P2: Relative --root absolutization & --write-jobs --style + --seed/--start-seed
// =========================================================================

#[test]
fn r19_p2_relative_root_and_write_jobs_style_and_start_seed() {
    let parent = temp_ws("p2_parent");
    let ws = parent.join("ws_rel");
    fs::create_dir_all(ws.join("pose/s")).unwrap();
    fs::write(ws.join("pose/s/1.png"), minimal_png([1, 2, 3])).unwrap();
    fs::write(ws.join("x.png"), minimal_png([4, 5, 6])).unwrap();
    let missing = parent.join("missing.json");

    let mut env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));
    env.set_cwd(&parent);

    // 1. Relative `--root ws_rel` must NOT double `ws_rel/ws_rel/...` and must emit absolute paths
    let r = invoke_cli(&[
        "vcue", "live-gpu-still", "--root", "ws_rel",
        "--write-jobs", "jobs/j.json",
        "--spec", "s/2|s/1,x.png|the hat|2",
        "--spec", "s/3|s/2_1|the coat",
    ]);
    assert!(r.ok, "relative --root --write-jobs failed: {}", r.human_text);
    assert_eq!(r.data["count"], json!(3));
    let jobs_written: Value =
        serde_json::from_str(&fs::read_to_string(ws.join("jobs/j.json")).unwrap()).unwrap();
    for item in jobs_written.as_array().unwrap() {
        for img in item["args"]["images"].as_array().unwrap() {
            let p = Path::new(img.as_str().unwrap());
            assert!(p.is_absolute(), "job image path must be absolute: {}", p.display());
            assert!(
                !p.display().to_string().contains("ws_rel/ws_rel"),
                "must not double relative root: {}",
                p.display()
            );
        }
    }

    // 2. `edit.py`-style `--style natural --seed 601`
    let r_edit = invoke_cli(&[
        "vcue", "live-gpu-still", "--root", "ws_rel",
        "--write-jobs", "jobs/edit_601.json",
        "--style", "natural",
        "--seed", "601",
        "--spec", "s/601|s/1,x.png|replace sleeves",
    ]);
    assert!(r_edit.ok, "edit.py style --write-jobs failed: {}", r_edit.human_text);
    let jobs_601: Value =
        serde_json::from_str(&fs::read_to_string(ws.join("jobs/edit_601.json")).unwrap()).unwrap();
    let j0 = &jobs_601[0];
    assert_eq!(j0["out"], json!("pose/s/601.png"));
    assert_eq!(j0["args"]["seed"], json!(601));
    assert!(
        j0["args"]["prompt"]
            .as_str()
            .unwrap()
            .ends_with(CORRECTION_NATURAL_SUFFIX),
        "natural style must use CORRECTION_NATURAL_SUFFIX"
    );

    // 3. Multi-seed with `--start-seed 601`
    let r_multi = invoke_cli(&[
        "vcue", "live-gpu-still", "--root", "ws_rel",
        "--write-jobs", "jobs/edit_multi.json",
        "--style", "natural",
        "--start-seed", "601",
        "--spec", "s/v|s/1|replace sleeves|2",
    ]);
    assert!(r_multi.ok, "multi start-seed failed: {}", r_multi.human_text);
    let jm: Value =
        serde_json::from_str(&fs::read_to_string(ws.join("jobs/edit_multi.json")).unwrap())
            .unwrap();
    assert_eq!(jm[0]["out"], json!("pose/s/v_601.png"));
    assert_eq!(jm[0]["args"]["seed"], json!(601));
    assert_eq!(jm[1]["out"], json!("pose/s/v_602.png"));
    assert_eq!(jm[1]["args"]["seed"], json!(602));
}
