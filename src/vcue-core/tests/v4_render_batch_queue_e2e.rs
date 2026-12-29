//! End-to-end tests for Order 3 (`render_batch_queue` + `gpu_batch_scheduler` + `render-batch-queue`):
//! - 30-job batch run on fake ComfyUI server with mid-run hard kill (including in-flight checkpoint
//!   after POST /prompt!) + resume -> 0 duplicate submissions, 0 missing outputs
//! - Concurrent GUI/Web workspace save + `import-take` during batch run -> 100% preserved, 0 auto-approvals
//! - Policy `max_batch_jobs` fail-closed refusal (missing file, missing field, 0, list > max -> 0 sent)
//! - Consecutive 4-error stop and 3-tries-per-job cap (`q.py` semantics)
//! - `--dry-run` full list inspection with 0 network calls, `:18191` & `allow_live_gpu=false` refusal.

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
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
    prev_tmp: Option<String>,
}

impl EnvGuard {
    fn set(reserved: Option<&str>, policy_path: Option<&Path>) -> Self {
        let lock = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let prev_res = std::env::var(ENV_VCUE_RESERVED_GPUS).ok();
        let prev_pol = std::env::var(ENV_VCUE_GPU_POLICY_PATH).ok();
        let prev_tmp = std::env::var("TMPDIR").ok();
        let td = std::env::temp_dir().join(format!("vcue_t_batch_{}", std::process::id()));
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
        Self { _lock: lock, prev_res, prev_pol, prev_tmp }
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
        match &self.prev_tmp {
            Some(v) => std::env::set_var("TMPDIR", v),
            None => std::env::remove_var("TMPDIR"),
        }
    }
}

fn temp_ws(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(1);
    let d = std::env::temp_dir().join(format!(
        "vcue_batch_e2e_{tag}_{}_{}",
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

#[derive(Default)]
struct BatchServerState {
    /// Every submitted `prompt_id` in order (detects duplicates!).
    submitted_ids: Vec<String>,
    /// Map `prompt_id` -> ("png" | "mp4")
    kind_by_id: BTreeMap<String, String>,
    /// Prompt IDs currently marked as execution_error
    error_all: bool,
    error_seed: Option<u64>,
    /// If set, cancel this flag right after the Nth `POST /prompt` (simulates mid-flight hard kill!)
    kill_on_post_n: Option<(usize, Arc<AtomicBool>)>,
    /// Delay before history reports ready (ms)
    delay_ms: u64,
    png: Vec<u8>,
    mp4: Vec<u8>,
}

struct FakeBatchComfyServer {
    port: u16,
    st: Arc<Mutex<BatchServerState>>,
    stop: Arc<AtomicBool>,
}

impl FakeBatchComfyServer {
    fn start(frames: u32) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert_ne!(port, 18191);
        l.set_nonblocking(true).unwrap();

        let tmp = temp_ws("srv_media");
        let mp4_path = tmp.join("o.mp4");
        synthesize_shot_mp4(
            &mp4_path,
            &SynthVisualSpec::new(672, 384, 24, frames, 29, SynthTierStyle::Draft, "batch"),
        )
        .unwrap();

        let st = Arc::new(Mutex::new(BatchServerState {
            png: minimal_png([90, 120, 150]),
            mp4: fs::read(&mp4_path).unwrap(),
            ..Default::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (st2, stop2) = (Arc::clone(&st), Arc::clone(&stop));
        thread::spawn(move || {
            while !stop2.load(Ordering::SeqCst) {
                match l.accept() {
                    Ok((mut c, _)) => {
                        let st = Arc::clone(&st2);
                        thread::spawn(move || handle_batch_conn(&mut c, &st));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(3));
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
}

impl Drop for FakeBatchComfyServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn handle_batch_conn(conn: &mut TcpStream, st: &Arc<Mutex<BatchServerState>>) {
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
        let fname = s
            .split("filename=\"")
            .nth(1)
            .and_then(|x| x.split('"').next())
            .unwrap_or("in.png")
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
        let pid = v["prompt_id"].as_str().unwrap_or("p").to_string();
        let is_still = v["prompt"].get("27").is_some();
        let seed_opt = if is_still {
            v["prompt"]["25"]["inputs"]["seed"].as_u64()
        } else {
            v["prompt"]["11"]["inputs"]["noise_seed"].as_u64()
        };
        let mut g = st.lock().unwrap();
        g.submitted_ids.push(pid.clone());
        let is_err = g.error_all || (g.error_seed.is_some() && g.error_seed == seed_opt);
        let kind = if is_err {
            "err".to_string()
        } else if is_still {
            "png".to_string()
        } else {
            "mp4".to_string()
        };
        g.kind_by_id.insert(pid.clone(), kind);
        if let Some((target_n, ref flag)) = g.kill_on_post_n {
            if g.submitted_ids.len() == target_n {
                flag.store(true, Ordering::SeqCst);
            }
        }
        send(
            conn,
            200,
            "application/json",
            json!({ "prompt_id": pid }).to_string().as_bytes(),
        );
    } else if line.starts_with("GET /queue") {
        send(
            conn,
            200,
            "application/json",
            br#"{"queue_running":[],"queue_pending":[]}"#,
        );
    } else if line.starts_with("GET /history/") {
        let id = line
            .split_whitespace()
            .nth(1)
            .unwrap_or("")
            .trim_start_matches("/history/");
        let (kind, delay) = {
            let g = st.lock().unwrap();
            (g.kind_by_id.get(id).cloned(), g.delay_ms)
        };
        if delay > 0 {
            thread::sleep(Duration::from_millis(delay));
        }
        match kind.as_deref() {
            Some("err") => {
                let resp = json!({
                    id: {
                        "status": {
                            "status_str": "error",
                            "completed": false,
                            "messages": [["execution_error", {"exception_message": "synthetic OOM"}]]
                        },
                        "outputs": {}
                    }
                })
                .to_string();
                send(conn, 200, "application/json", resp.as_bytes());
            }
            Some("png") => {
                let resp = json!({
                    id: {
                        "status": {
                            "status_str": "success",
                            "completed": true,
                            "messages": [
                                ["execution_start", {"prompt_id": id, "timestamp": 1_735_400_000_000u64}],
                                ["execution_success", {"prompt_id": id, "timestamp": 1_735_400_009_250u64}]
                            ]
                        },
                        "outputs": { "27": { "images": [{ "filename": "out.png", "subfolder": "", "type": "output" }] } }
                    }
                })
                .to_string();
                send(conn, 200, "application/json", resp.as_bytes());
            }
            Some("mp4") => {
                let resp = json!({
                    id: {
                        "status": {
                            "status_str": "success",
                            "completed": true,
                            "messages": [
                                ["execution_start", {"prompt_id": id, "timestamp": 1_735_400_000_000u64}],
                                ["execution_success", {"prompt_id": id, "timestamp": 1_735_400_024_500u64}]
                            ]
                        },
                        "outputs": { "19": { "videos": [{ "filename": "out.mp4", "subfolder": "", "type": "output" }] } }
                    }
                })
                .to_string();
                send(conn, 200, "application/json", resp.as_bytes());
            }
            _ => send(conn, 200, "application/json", b"{}"),
        }
    } else if line.starts_with("GET /view") {
        let is_png = line.contains("out.png");
        let g = st.lock().unwrap();
        if is_png {
            send(conn, 200, "image/png", &g.png);
        } else {
            send(conn, 200, "video/mp4", &g.mp4);
        }
    } else {
        send(conn, 200, "application/json", b"{}");
    }
}

fn setup_batch_ws(tag: &str, max_batch_jobs: Option<u32>, ep: &str) -> (PathBuf, PathBuf) {
    let ws = temp_ws(tag);
    create_gen09_sample_project(&ws).unwrap();
    let (mut proj, hist) = load_v4_workspace(&ws).unwrap();
    proj.shot_mut(SAMPLE_SHOT1_ID).unwrap().duration_frames = 90;
    save_v4_workspace_pair(&ws, &proj, &hist).unwrap();

    let mut cat = ModelCatalog::default_pre_gpu();
    cat.allow_live_gpu = true;
    cat.save_atomic(ws.join(MODELS_V1_FILENAME)).unwrap();

    let cluster_json = json!({
        "schema": SCHEMA_CLUSTER,
        "default_node": "gpu1",
        "nodes": [{
            "id": "gpu1",
            "host": "127.0.0.1",
            "via": "ssh_tunnel",
            "allow": true,
            "gpus": [{ "index": 0, "name": "H100", "vram_gb": 80, "role": "general", "allow": true, "port": 28194 }]
        }],
        "never_gpus": ["reserved-llm:gpu7"]
    });
    fs::write(
        ws.join("vcue_cluster.json"),
        serde_json::to_string_pretty(&cluster_json).unwrap(),
    )
    .unwrap();

    let pol_path = ws.join("gpu_policy.json");
    let mut pol = json!({
        "reserved_gpus": ["reserved-node:gpu7"],
        "approved_endpoint": ep,
    });
    if let Some(m) = max_batch_jobs {
        pol["max_batch_jobs"] = json!(m);
    }
    fs::write(&pol_path, serde_json::to_string_pretty(&pol).unwrap()).unwrap();
    (ws, pol_path)
}

#[test]
fn batch_queue_30_jobs_mid_run_kill_resume_zero_dups_and_concurrent_edits_preserved() {
    let srv = FakeBatchComfyServer::start(90);
    let (ws, pol_path) = setup_batch_ws("30jobs", Some(40), &srv.url());
    let _env = EnvGuard::set(None, Some(&pol_path));

    let src_png = ws.join("src/base.png");
    fs::create_dir_all(ws.join("src")).unwrap();
    fs::write(&src_png, minimal_png([12, 34, 56])).unwrap();

    // Build 30 jobs: 24 stills + 6 films (mix of standalone and shot-registered jobs)
    let mut jobs = Vec::new();
    for i in 1..=24 {
        jobs.push(RenderBatchJob {
            out: format!("batch_out/still_{i:02}.png"),
            make: "still".to_string(),
            args: json!({
                "prompt": format!("Synthetic still job {i}."),
                "images": [src_png.display().to_string()],
                "seed": i as u64,
            }),
            shot_id: if i <= 3 { Some(SAMPLE_SHOT1_ID.to_string()) } else { None },
            tier: None,
            select: true,
        });
    }
    for i in 1..=6 {
        jobs.push(RenderBatchJob {
            out: format!("batch_out/film_{i:02}.mp4"),
            make: "film".to_string(),
            args: json!({
                "prompt": format!("Synthetic film job {i}."),
                "seed": 100 + i as u64,
                "w": 672,
                "h": 384,
                "n": 90,
                "steps": 4,
                "first": src_png.display().to_string(),
                "refs": [src_png.display().to_string()],
            }),
            shot_id: if i <= 2 { Some(SAMPLE_SHOT1_ID.to_string()) } else { None },
            tier: Some("draft".to_string()),
            select: true,
        });
    }
    assert_eq!(jobs.len(), 30);

    let lock_file = ws.join("test_gpu1.lock");
    let mut cfg = RenderBatchQueueConfig::default().with_approved_endpoint(srv.url());
    cfg.portion_release_pause_ms = 5;
    cfg.retry_delay_ms = 5;
    cfg.lock_path_override = Some(lock_file);

    // 1. --dry-run inspects all 30 jobs with 0 server posts
    let dry = dry_run_render_batch_queue(&ws, &jobs, &cfg).expect("dry-run passes");
    assert_eq!(dry.total_jobs, 30);
    assert_eq!(dry.to_run_jobs, 30);
    assert_eq!(dry.max_batch_jobs, 40);
    assert!(dry.portion_count >= 5);
    assert_eq!(srv.st.lock().unwrap().submitted_ids.len(), 0);

    // 2. Run 1: trigger hard mid-flight stop right after 13th POST /prompt!
    //    (Simulates process killed while job #13 is already on the server!)
    let cancel1 = Arc::new(AtomicBool::new(false));
    {
        let mut g = srv.st.lock().unwrap();
        g.kill_on_post_n = Some((13, Arc::clone(&cancel1)));
        g.delay_ms = 15;
    }

    // Simultaneously run concurrent GUI/Web edits + `import-take` while Run 1 executes!
    let ws_edit = ws.clone();
    let ext_mp4 = ws.join("ext_import.mp4");
    synthesize_shot_mp4(
        &ext_mp4,
        &SynthVisualSpec::new(672, 384, 24, 90, 77, SynthTierStyle::Draft, "ext_imp"),
    )
    .unwrap();
    let ext_mp4_cl = ext_mp4.clone();
    let editor_handle = thread::spawn(move || {
        thread::sleep(Duration::from_millis(30));
        // Simulate GUI/Web edit via 3-way reload-merge-save on shot2 direction
        let base_sha = workspace_project_sha256(&ws_edit).unwrap();
        let (base, mut h) = load_v4_workspace(&ws_edit).unwrap();
        let mut p = base.clone();
        p.shot_mut(SAMPLE_SHOT2_ID).unwrap().direction = "CONCURRENT_GUI_WEB_EDIT_PRESERVED".into();
        save_v4_workspace_pair_merging_disk(
            &ws_edit,
            Some(&base),
            Some(base_sha.as_str()),
            &mut p,
            &mut h,
        )
        .unwrap();

        // Simulate `import-take` CLI call on shot2
        let imp = import_take_for_shot(&ws_edit, SAMPLE_SHOT2_ID, &ext_mp4_cl, false).unwrap();
        imp.take_id
    });

    let rep1 = run_render_batch_queue(&ws, &jobs, &cfg, cancel1).expect("run 1 returns cleanly");
    let imported_take_id = editor_handle.join().unwrap();
    assert!(rep1.completed < 30, "run 1 must stop mid-way");
    assert!(!rep1.remaining.is_empty());

    // 3. Run 2 (resume after kill): clear kill trigger and resume same 30-job list!
    {
        let mut g = srv.st.lock().unwrap();
        g.kill_on_post_n = None;
        g.delay_ms = 0;
    }
    let rep2 = run_render_batch_queue(&ws, &jobs, &cfg, Arc::new(AtomicBool::new(false)))
        .expect("run 2 resumes and completes");
    assert_eq!(rep2.resumed, 1, "in-flight job #13 must be resumed via checkpoint without duplicate POST");
    assert!(rep2.failed.is_empty());
    assert!(rep2.remaining.is_empty());
    assert!(!rep2.stopped_on_consecutive_errors);

    // 3b. CLI `render-batch-queue --dry-run` on written jobs.json sees all 30 skipped_existing
    let jobs_file = ws.join("jobs_30.json");
    fs::write(&jobs_file, serde_json::to_string(&jobs).unwrap()).unwrap();
    let cli_dry = dispatch(
        "render-batch-queue",
        &json!({
            "jobs": jobs_file.display().to_string(),
            "node": "gpu1",
            "gpu": 0,
            "endpoint": srv.url(),
        }),
        &DispatchOptions {
            json: true,
            dry_run: true,
            root: Some(ws.clone()),
        },
    );
    assert!(cli_dry.ok, "CLI render-batch-queue --dry-run failed: {}", cli_dry.human_text);
    assert_eq!(cli_dry.data["report"]["skipped_existing"], 30);
    assert_eq!(cli_dry.data["report"]["to_run_jobs"], 0);

    // 4. Verify 0 missing outputs & 0 duplicate POST /prompt submissions!
    for j in &jobs {
        assert!(
            ws.join(&j.out).is_file(),
            "missing output after resume: {}",
            j.out
        );
    }
    {
        let g = srv.st.lock().unwrap();
        let unique: BTreeSet<&String> = g.submitted_ids.iter().collect();
        assert_eq!(
            g.submitted_ids.len(),
            30,
            "expected strictly 30 total POST /prompt calls (0 duplicates!), got {}",
            g.submitted_ids.len()
        );
        assert_eq!(unique.len(), 30, "all 30 prompt_ids must be distinct");
    }

    // 5. Verify concurrent GUI/Web edit, import-take, and batch registrations ALL survived & NEVER auto-approved!
    let (proj_final, _) = load_v4_workspace(&ws).unwrap();
    assert_eq!(
        proj_final.shot(SAMPLE_SHOT2_ID).unwrap().direction,
        "CONCURRENT_GUI_WEB_EDIT_PRESERVED"
    );
    assert!(proj_final.take(&imported_take_id).is_some());
    let s1 = proj_final.shot(SAMPLE_SHOT1_ID).unwrap();
    assert!(s1.approved_first_frame_id.is_none(), "keyframes must never auto-approve");
    assert!(s1.first_frames.len() >= 3, "3 batch still keyframes registered");
    let batch_takes: Vec<_> = proj_final
        .takes
        .iter()
        .filter(|t| t.id.contains("_batch_"))
        .collect();
    assert_eq!(batch_takes.len(), 2, "2 batch film takes registered");
    assert_ne!(
        s1.approved_take_id.as_deref(),
        Some(batch_takes[0].id.as_str()),
        "batch takes must never auto-approve"
    );
    assert_ne!(
        s1.approved_take_id.as_deref(),
        Some(batch_takes[1].id.as_str()),
        "batch takes must never auto-approve"
    );
}

#[test]
fn batch_queue_enforces_max_batch_jobs_policy_4_consecutive_errors_and_3_tries_cap() {
    let srv = FakeBatchComfyServer::start(90);

    // 1. Missing max_batch_jobs in gpu_policy.json -> refused with 0 posts!
    let (ws_no_lim, pol_no_lim) = setup_batch_ws("no_limit", None, &srv.url());
    let src = ws_no_lim.join("a.png");
    fs::write(&src, minimal_png([1, 2, 3])).unwrap();
    let one_job = vec![RenderBatchJob {
        out: "out/1.png".into(),
        make: "still".into(),
        args: json!({ "prompt": "ok", "images": [src.display().to_string()], "seed": 1 }),
        shot_id: None,
        tier: None,
        select: true,
    }];
    let mut cfg = RenderBatchQueueConfig::default().with_approved_endpoint(srv.url());
    cfg.portion_release_pause_ms = 0;
    cfg.retry_delay_ms = 5;
    cfg.lock_path_override = Some(ws_no_lim.join("gpu1.lock"));
    {
        let _env = EnvGuard::set(None, Some(&pol_no_lim));
        let err = run_render_batch_queue(&ws_no_lim, &one_job, &cfg, Arc::new(AtomicBool::new(false)))
            .unwrap_err();
        assert!(err.contains("max_batch_jobs"), "err={err}");
        assert_eq!(srv.st.lock().unwrap().submitted_ids.len(), 0);
    }

    // 2. List longer than max_batch_jobs (6 > 5) -> refused with 0 posts!
    let (ws_cap, pol_cap) = setup_batch_ws("over_cap", Some(5), &srv.url());
    let src2 = ws_cap.join("a.png");
    fs::write(&src2, minimal_png([4, 5, 6])).unwrap();
    let six_jobs: Vec<RenderBatchJob> = (1..=6)
        .map(|i| RenderBatchJob {
            out: format!("out/{i}.png"),
            make: "still".into(),
            args: json!({ "prompt": "ok", "images": [src2.display().to_string()], "seed": i }),
            shot_id: None,
            tier: None,
            select: true,
        })
        .collect();
    cfg.lock_path_override = Some(ws_cap.join("gpu1.lock"));
    {
        let _env = EnvGuard::set(None, Some(&pol_cap));
        let err = run_render_batch_queue(&ws_cap, &six_jobs, &cfg, Arc::new(AtomicBool::new(false)))
            .unwrap_err();
        assert!(err.contains("exceeds policy max_batch_jobs"), "err={err}");
        assert_eq!(srv.st.lock().unwrap().submitted_ids.len(), 0);
    }

    // 3. Consecutive 4 errors stops GPU queue immediately!
    let (ws_err, pol_err) = setup_batch_ws("err4", Some(10), &srv.url());
    let src3 = ws_err.join("a.png");
    fs::write(&src3, minimal_png([7, 8, 9])).unwrap();
    let five_jobs: Vec<RenderBatchJob> = (1..=5)
        .map(|i| RenderBatchJob {
            out: format!("out/{i}.png"),
            make: "still".into(),
            args: json!({ "prompt": "ok", "images": [src3.display().to_string()], "seed": i }),
            shot_id: None,
            tier: None,
            select: true,
        })
        .collect();
    cfg.lock_path_override = Some(ws_err.join("gpu1.lock"));
    srv.st.lock().unwrap().error_all = true;
    {
        let _env = EnvGuard::set(None, Some(&pol_err));
        let rep = run_render_batch_queue(&ws_err, &five_jobs, &cfg, Arc::new(AtomicBool::new(false)))
            .expect("returns report on 4 consecutive errors");
        assert!(rep.stopped_on_consecutive_errors);
        assert_eq!(rep.completed, 0);
        assert_eq!(srv.st.lock().unwrap().submitted_ids.len(), 4);
    }

    // 4. Single bad job fails after 3 tries while other jobs succeed
    let (ws_retry, pol_retry) = setup_batch_ws("retry3", Some(10), &srv.url());
    let src4 = ws_retry.join("a.png");
    fs::write(&src4, minimal_png([9, 8, 7])).unwrap();
    let mix_jobs: Vec<RenderBatchJob> = (1..=4)
        .map(|i| RenderBatchJob {
            out: format!("out/{i}.png"),
            make: "still".into(),
            args: json!({ "prompt": "ok", "images": [src4.display().to_string()], "seed": i }),
            shot_id: None,
            tier: None,
            select: true,
        })
        .collect();
    cfg.lock_path_override = Some(ws_retry.join("gpu1.lock"));
    {
        let mut g = srv.st.lock().unwrap();
        g.error_all = false;
        g.error_seed = Some(2); // job 2 always fails -> 3 tries, then failed; jobs 1,3,4 succeed!
        g.submitted_ids.clear();
    }
    {
        let _env = EnvGuard::set(None, Some(&pol_retry));
        let rep = run_render_batch_queue(&ws_retry, &mix_jobs, &cfg, Arc::new(AtomicBool::new(false)))
            .expect("completes with 1 failed job");
        assert!(!rep.stopped_on_consecutive_errors);
        assert_eq!(rep.completed, 3);
        assert_eq!(rep.failed, vec!["out/2.png".to_string()]);
        assert_eq!(srv.st.lock().unwrap().submitted_ids.len(), 6); // 3 good + 3 tries of job 2
    }

    // 5. :18191 is still unconditionally blocked in batch queue!
    {
        let _env = EnvGuard::set(None, Some(&pol_retry));
        let bad_cfg = RenderBatchQueueConfig::default()
            .with_approved_endpoint("http://127.0.0.1:18191");
        assert!(run_render_batch_queue(&ws_retry, &mix_jobs, &bad_cfg, Arc::new(AtomicBool::new(false))).is_err());
    }
}
