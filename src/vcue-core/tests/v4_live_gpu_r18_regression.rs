//! Strict `assert!`-enforced R18 regression tests for Reviewer P1-1, P1-2, P1-3, and P2:
//! - P1-1: `--steps 4|8` LoRA switching, profile non-4/8 step refusal (`--tier standard` 24 steps),
//!   and unknown flag refusal on `live-gpu-shot`, `live-gpu-still`, and `render-batch-queue`.
//! - P1-2: Strict resume matching for `live-gpu-shot` (5 cases: seed diff, first diff, first/last
//!   swapped, steps diff, exact match -> resumes), legacy `live_gpu_active.json` fallback, and
//!   `live-gpu-still` resume (seed, ordered reference images, dimensions).
//! - P1-3: `--guidance` + film-builder flag refusal (`--first` hint) and duplicate non-repeatable
//!   flag refusal in `run_cli` (`--tier standard --tier standard` -> exit 2).
//! - P2: `recipe.role_inputs` records role-bound inputs (preserving duplicate file across `first`
//!   and `ref:0`) while legacy `Recipe` JSON without `role_inputs` deserializes cleanly.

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
    prev_tmp: Option<String>,
}

impl EnvGuard {
    fn set(reserved: Option<&str>, policy_path: Option<&Path>) -> Self {
        let lock = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let prev_res = std::env::var(ENV_VCUE_RESERVED_GPUS).ok();
        let prev_pol = std::env::var(ENV_VCUE_GPU_POLICY_PATH).ok();
        let prev_tmp = std::env::var("TMPDIR").ok();
        let td = std::env::temp_dir().join(format!("vcue_t_r18_{}", std::process::id()));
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
        "vcue_r18_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn minimal_png(rgb: [u8; 3]) -> Vec<u8> {
    let mut raw = vec![0u8, rgb[0], rgb[1], rgb[2]];
    let mut zlib = vec![0x78, 0x01, 0x01];
    let len = raw.len() as u16;
    zlib.extend_from_slice(&len.to_le_bytes());
    zlib.extend_from_slice(&(!len).to_le_bytes());
    zlib.append(&mut raw);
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
                crc = if (crc & 1) != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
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
struct R18ServerState {
    posts: Vec<Value>,
    uploads: usize,
    ready: bool,
    running: Vec<String>,
    mp4: Vec<u8>,
    png: Vec<u8>,
}

struct R18Server {
    port: u16,
    st: Arc<Mutex<R18ServerState>>,
    stop: Arc<AtomicBool>,
}

impl R18Server {
    fn start(frames: u32, ready: bool) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert_ne!(port, 18191);
        l.set_nonblocking(true).unwrap();

        let tmp = temp_ws("srv_mp4");
        let p = tmp.join("o.mp4");
        synthesize_shot_mp4(
            &p,
            &SynthVisualSpec::new(672, 384, 24, frames, 17, SynthTierStyle::Draft, "r18"),
        )
        .unwrap();
        let st = Arc::new(Mutex::new(R18ServerState {
            ready,
            mp4: fs::read(&p).unwrap(),
            png: minimal_png([120, 130, 140]),
            ..Default::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (st2, stop2) = (Arc::clone(&st), Arc::clone(&stop));
        thread::spawn(move || {
            while !stop2.load(Ordering::SeqCst) {
                match l.accept() {
                    Ok((mut c, _)) => {
                        let st = Arc::clone(&st2);
                        thread::spawn(move || handle_r18_conn(&mut c, &st));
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
}

impl Drop for R18Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn handle_r18_conn(conn: &mut TcpStream, st: &Arc<Mutex<R18ServerState>>) {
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
        st.lock().unwrap().uploads += 1;
        let s = String::from_utf8_lossy(body);
        let fname = s
            .split("filename=\"")
            .nth(1)
            .and_then(|x| x.split('"').next())
            .unwrap_or("up.png");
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
        let pid = v["prompt_id"].as_str().unwrap_or("pid").to_string();
        let mut g = st.lock().unwrap();
        g.posts.push(v);
        if !g.ready && !g.running.contains(&pid) {
            g.running.push(pid.clone());
        }
        send(
            conn,
            200,
            "application/json",
            json!({ "prompt_id": pid }).to_string().as_bytes(),
        );
    } else if line.starts_with("GET /queue") {
        let g = st.lock().unwrap();
        let run: Vec<Value> = g.running.iter().map(|id| json!([0, id])).collect();
        send(
            conn,
            200,
            "application/json",
            json!({ "queue_running": run, "queue_pending": [] })
                .to_string()
                .as_bytes(),
        );
    } else if line.starts_with("GET /history/") {
        let id = line
            .split_whitespace()
            .nth(1)
            .unwrap_or("")
            .trim_start_matches("/history/");
        let g = st.lock().unwrap();
        if g.ready {
            let is_still = g
                .posts
                .last()
                .and_then(|p| p["prompt"].get("27"))
                .is_some();
            let outputs = if is_still {
                json!({ "27": { "images": [{ "filename": "o.png", "subfolder": "", "type": "output" }] } })
            } else {
                json!({ "19": { "videos": [{ "filename": "o.mp4", "subfolder": "", "type": "output" }] } })
            };
            let resp = json!({
                &*id: {
                    "status": { "status_str": "success", "completed": true, "messages": [["execution_start", {"prompt_id": &*id, "timestamp": 1_735_400_000_000u64}], ["execution_success", {"prompt_id": &*id, "timestamp": 1_735_400_015_250u64}]] },
                    "outputs": outputs
                }
            })
            .to_string();
            send(conn, 200, "application/json", resp.as_bytes());
        } else {
            send(conn, 200, "application/json", b"{}");
        }
    } else if line.starts_with("GET /view") {
        let g = st.lock().unwrap();
        if line.contains("o.png") {
            send(conn, 200, "image/png", &g.png);
        } else {
            send(conn, 200, "video/mp4", &g.mp4);
        }
    } else {
        send(conn, 404, "application/json", b"{}");
    }
}

fn setup_r18_ws(tag: &str) -> (PathBuf, PathBuf) {
    let ws = temp_ws(tag);
    create_gen09_sample_project(&ws).unwrap();
    let (mut proj, hist) = load_v4_workspace(&ws).unwrap();
    proj.shot_mut(SAMPLE_SHOT1_ID).unwrap().duration_frames = 90;
    save_v4_workspace_pair(&ws, &proj, &hist).unwrap();

    let mut cat = ModelCatalog::default_pre_gpu();
    cat.allow_live_gpu = true;
    let draft = cat
        .profile_mut(ModelStage::VideoShot, QualityTier::Draft)
        .unwrap();
    draft.width = 672;
    draft.height = 384;
    draft.steps = 4;
    // Standard profile stays at 24 steps to verify non-4/8 refusal!
    cat.save_atomic(ws.join(MODELS_V1_FILENAME)).unwrap();

    let missing_policy = ws.join("missing.json");
    (ws, missing_policy)
}

#[test]
fn p1_1_and_p1_3_flags_steps_unknown_guidance_and_duplicate_refusals() {
    let (ws, missing) = setup_r18_ws("flags");
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));
    let img = ws.join("a.png");
    let prompt_f = ws.join("p.txt");
    fs::write(&img, minimal_png([1, 2, 3])).unwrap();
    fs::write(&prompt_f, "Prompt text.").unwrap();
    let ep = "http://127.0.0.1:29999";
    let dry = DispatchOptions {
        json: true,
        dry_run: true,
        root: Some(ws.clone()),
    };

    // P1-1: Unknown flag `--lst` refused with exit code 2 on live-gpu-shot
    let u_shot = dispatch(
        "live-gpu-shot",
        &json!({
            "shot": SAMPLE_SHOT1_ID, "prompt_file": prompt_f.display().to_string(),
            "seed": 1, "first": img.display().to_string(), "lst": img.display().to_string(),
            "endpoint": ep, "confirm_single_click": true
        }),
        &dry,
    );
    assert!(!u_shot.ok && u_shot.exit_code == 2);
    assert!(u_shot.human_text.contains("--lst"));

    // P1-1: Unknown flag refused on live-gpu-still and render-batch-queue
    let u_still = dispatch(
        "live-gpu-still",
        &json!({ "shot": SAMPLE_SHOT1_ID, "bogus_opt": 1, "confirm_single_click": true }),
        &dry,
    );
    assert!(!u_still.ok && u_still.exit_code == 2);
    assert!(u_still.human_text.contains("--bogus-opt"));

    let u_batch = dispatch(
        "render-batch-queue",
        &json!({ "jobs": "j.json", "unknown_arg": 1 }),
        &dry,
    );
    assert!(!u_batch.ok && u_batch.exit_code == 2);

    // P1-1: Profile steps=24 (--tier standard without --steps) MUST be refused on film builder path!
    let std_24 = dispatch(
        "live-gpu-shot",
        &json!({
            "shot": SAMPLE_SHOT1_ID, "tier": "standard",
            "prompt_file": prompt_f.display().to_string(), "seed": 1,
            "first": img.display().to_string(), "endpoint": ep, "confirm_single_click": true
        }),
        &dry,
    );
    assert!(!std_24.ok, "24-step profile must be refused on film builder");
    assert!(std_24.human_text.contains("4, 8, or 20"));

    // With explicit --steps 8, --tier standard succeeds with 8-step LoRA
    let std_8 = dispatch(
        "live-gpu-shot",
        &json!({
            "shot": SAMPLE_SHOT1_ID, "tier": "standard", "steps": 8,
            "prompt_file": prompt_f.display().to_string(), "seed": 1,
            "first": img.display().to_string(), "endpoint": ep, "confirm_single_click": true
        }),
        &dry,
    );
    assert!(std_8.ok, "explicit --steps 8 must succeed: {}", std_8.human_text);
    assert_eq!(std_8.data["workflow"]["2"]["inputs"]["lora_name"], FL2VA_LORA_8STEP);
    assert_eq!(std_8.data["workflow"]["10"]["inputs"]["steps"], 8);

    // --steps combined with --workflow-template MUST be refused (exit 2), never silently ignored
    let tpl_path = ws.join("tpl.json");
    fs::write(&tpl_path, "{}").unwrap();
    let tpl_steps = dispatch(
        "live-gpu-shot",
        &json!({
            "shot": SAMPLE_SHOT1_ID,
            "workflow_template": tpl_path.display().to_string(),
            "steps": 8,
            "endpoint": ep, "confirm_single_click": true
        }),
        &dry,
    );
    assert_eq!(
        tpl_steps.exit_code, 2,
        "--workflow-template + --steps must exit 2: {}",
        tpl_steps.human_text
    );

    // P1-3: --guidance combined with --seed or --prompt-file MUST refuse with --first guidance!
    for extra in [
        json!({ "shot": SAMPLE_SHOT1_ID, "guidance": img.display().to_string(), "seed": 1, "endpoint": ep, "confirm_single_click": true }),
        json!({ "shot": SAMPLE_SHOT1_ID, "guidance": img.display().to_string(), "prompt_file": prompt_f.display().to_string(), "endpoint": ep, "confirm_single_click": true }),
    ] {
        let r = dispatch("live-gpu-shot", &extra, &dry);
        assert!(!r.ok && r.exit_code == 2, "--guidance + film flag must refuse");
        assert!(r.human_text.contains("--first"), "err={}", r.human_text);
    }

    // P1-3: Duplicate non-repeatable CLI flags refused in run_cli (`--tier standard --tier standard`)
    let dup_rc = run_cli(&[
        "live-gpu-shot".into(),
        "--root".into(),
        ws.display().to_string(),
        "--dry-run".into(),
        "--json".into(),
        "--shot".into(),
        SAMPLE_SHOT1_ID.into(),
        "--tier".into(),
        "standard".into(),
        "--tier".into(),
        "standard".into(),
        "--confirm-single-click".into(),
    ]);
    assert_eq!(dup_rc, 2, "duplicate --tier must exit 2");

    // Negative --seed -1 refused with exit 2
    let neg_seed_rc = run_cli(&[
        "live-gpu-shot".into(),
        "--root".into(),
        ws.display().to_string(),
        "--dry-run".into(),
        "--shot".into(),
        SAMPLE_SHOT1_ID.into(),
        "--seed".into(),
        "-1".into(),
        "--confirm-single-click".into(),
    ]);
    assert_eq!(neg_seed_rc, 2, "--seed -1 must exit 2");

    // Repeatable --ref allowed twice in run_cli
    let ok_ref_rc = run_cli(&[
        "live-gpu-shot".into(),
        "--root".into(),
        ws.display().to_string(),
        "--dry-run".into(),
        "--json".into(),
        "--shot".into(),
        SAMPLE_SHOT1_ID.into(),
        "--prompt-file".into(),
        prompt_f.display().to_string(),
        "--seed".into(),
        "1".into(),
        "--ref".into(),
        img.display().to_string(),
        "--ref".into(),
        img.display().to_string(),
        "--endpoint".into(),
        ep.into(),
        "--confirm-single-click".into(),
    ]);
    assert_eq!(ok_ref_rc, 0, "repeatable --ref must exit 0");
}

#[test]
fn p1_2_and_p2_film_resume_5_cases_legacy_active_and_role_inputs_in_recipe() {
    let (ws, missing) = setup_r18_ws("resume_film");
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));
    let srv = R18Server::start(90, false);

    let a = ws.join("a.png");
    let b = ws.join("b.png");
    let c = ws.join("c.png");
    let pf = ws.join("p.txt");
    fs::write(&a, minimal_png([10, 20, 30])).unwrap();
    fs::write(&b, minimal_png([40, 50, 60])).unwrap();
    fs::write(&c, minimal_png([70, 80, 90])).unwrap();
    fs::write(&pf, "Same prompt for resume test.").unwrap();

    let make_film_req = |seed: u64, first: &Path, last: &Path, steps: u32, wait_ms: u64| {
        let mut req = SingleLiveGpuJobRequest::film_shot(
            SAMPLE_SHOT1_ID,
            LiveGpuFilmInputs {
                prompt_file: Some(pf.clone()),
                first_frame: Some(first.to_path_buf()),
                last_frame: Some(last.to_path_buf()),
                ref_images: vec![first.to_path_buf()], // same file as first to test P2 role_inputs!
                ..Default::default()
            },
        )
        .with_explicit_user_click()
        .with_approved_endpoint(srv.url());
        req.seed = Some(seed);
        req.steps_override = Some(steps);
        req.timeouts.poll_interval = Duration::from_millis(15);
        req.timeouts.max_wait = Duration::from_millis(wait_ms);
        req
    };

    // Initial submit (seed=1, first=A, last=B, ref0=A, steps=4) times out -> leaves active record
    let r_init = make_film_req(1, &a, &b, 4, 100);
    assert!(submit_single_live_gpu_job(&ws, &r_init, Arc::new(AtomicBool::new(false))).is_err());
    assert_eq!(srv.st.lock().unwrap().posts.len(), 1);
    assert!(inspect_active_live_gpu_job(&ws).unwrap().is_some());

    // Server finishes job
    {
        let mut g = srv.st.lock().unwrap();
        g.ready = true;
        g.running.clear();
    }

    // Case 1: Only seed differs (seed=2) -> REFUSED!
    let err_seed = submit_single_live_gpu_job(&ws, &make_film_req(2, &a, &b, 4, 2000), Arc::new(AtomicBool::new(false)))
        .unwrap_err();
    assert!(err_seed.contains("seed") && err_seed.contains("--discard-active"), "err={err_seed}");

    // Case 2: Only first image differs (first=C) -> REFUSED!
    let err_first = submit_single_live_gpu_job(&ws, &make_film_req(1, &c, &b, 4, 2000), Arc::new(AtomicBool::new(false)))
        .unwrap_err();
    assert!(err_first.contains("role-bound") && err_first.contains("--discard-active"), "err={err_first}");

    // Case 3: First and last swapped (first=B, last=A) -> REFUSED!
    let mut r_swap = make_film_req(1, &b, &a, 4, 2000);
    if let LiveGpuRenderMode::FilmGraph(ref mut fg) = r_swap.mode {
        fg.ref_images = vec![a.clone()]; // keep ref0=A so ONLY first<->last swapped!
    }
    let err_swap = submit_single_live_gpu_job(&ws, &r_swap, Arc::new(AtomicBool::new(false)))
        .unwrap_err();
    assert!(err_swap.contains("role-bound") && err_swap.contains("--discard-active"), "err={err_swap}");

    // Case 4: Only steps differs (steps=8) -> REFUSED!
    let err_steps = submit_single_live_gpu_job(&ws, &make_film_req(1, &a, &b, 8, 2000), Arc::new(AtomicBool::new(false)))
        .unwrap_err();
    assert!(err_steps.contains("steps") && err_steps.contains("--discard-active"), "err={err_steps}");

    // Verify 0 duplicate POSTs occurred across all 4 refusals
    assert_eq!(srv.st.lock().unwrap().posts.len(), 1);

    // Case 5: Exact match -> RESUME SUCCEEDS!
    let rep = submit_single_live_gpu_job(&ws, &make_film_req(1, &a, &b, 4, 3000), Arc::new(AtomicBool::new(false)))
        .expect("exact match resume succeeds");
    assert!(rep.resumed_existing_job);
    assert_eq!(srv.st.lock().unwrap().posts.len(), 1);

    // P2: Verify recipe.role_inputs preserved BOTH first=a.png AND ref:0=a.png AND last=b.png!
    let (proj, _) = load_v4_workspace(&ws).unwrap();
    let take = proj.take(&rep.take_id).expect("registered take");
    let recipe = take.recipe.as_ref().expect("recipe");
    let roles: Vec<(&str, &str)> = recipe
        .role_inputs
        .iter()
        .map(|r| (r.role.as_str(), r.path.as_str()))
        .collect();
    assert_eq!(
        roles,
        vec![("first", "a.png"), ("last", "b.png"), ("ref:0", "a.png")]
    );

    // P2 backwards compat: legacy Recipe JSON without role_inputs deserializes cleanly
    let legacy: Recipe = serde_json::from_str(
        r#"{"engine":"h3","workflow_sha":"abc","prompt":"hi","seed":1,"inputs":[]}"#,
    )
    .expect("legacy recipe JSON deserializes");
    assert!(legacy.role_inputs.is_empty());

    // Legacy live_gpu_active.json (no role_inputs, no steps) still checks seed & inputs sha256!
    let legacy_active = json!({
        "prompt_id": "legacy_pid",
        "shot_id": SAMPLE_SHOT1_ID,
        "tier": "draft",
        "endpoint": srv.url(),
        "started_at": "2026-12-29T00:00:00Z",
        "pid": 1234,
        "submission_state": "submission_confirmed",
        "prompt": "Same prompt for resume test.",
        "seed": 1,
        "workflow_sha": "deadbeef",
        "mode_kind": "film_graph",
        "inputs": [{ "path": "a.png", "sha256": sha256_file(&a).unwrap() }],
        "guidance_used": null,
        "uploaded_files": []
    });
    fs::write(
        ws.join(LIVE_GPU_ACTIVE_REL_PATH),
        serde_json::to_string_pretty(&legacy_active).unwrap(),
    )
    .unwrap();
    let err_leg_seed =
        submit_single_live_gpu_job(&ws, &make_film_req(99, &a, &b, 4, 2000), Arc::new(AtomicBool::new(false)))
            .unwrap_err();
    assert!(err_leg_seed.contains("seed"), "legacy active must reject diff seed: {err_leg_seed}");
    let err_leg_inp =
        submit_single_live_gpu_job(&ws, &make_film_req(1, &c, &b, 4, 2000), Arc::new(AtomicBool::new(false)))
            .unwrap_err();
    assert!(err_leg_inp.contains("sha256"), "legacy active must reject diff inputs: {err_leg_inp}");
}

#[test]
fn p1_2_still_resume_checks_seed_image_order_and_dimensions() {
    let (ws, missing) = setup_r18_ws("resume_still");
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));
    let srv = R18Server::start(90, false);

    let a = ws.join("a.png");
    let b = ws.join("b.png");
    fs::write(&a, minimal_png([11, 22, 33])).unwrap();
    fs::write(&b, minimal_png([44, 55, 66])).unwrap();

    let make_still_req = |seed: u64, imgs: Vec<PathBuf>, w: u32, h: u32, wait_ms: u64| {
        let mut req = SingleLiveStillRequest::new(imgs, seed)
            .with_explicit_user_click()
            .with_approved_endpoint(srv.url());
        req.shot_id = Some(SAMPLE_SHOT1_ID.to_string());
        req.prompt_text = Some("Refine lighting.".to_string());
        req.width = w;
        req.height = h;
        req.timeouts.poll_interval = Duration::from_millis(15);
        req.timeouts.max_wait = Duration::from_millis(wait_ms);
        req
    };

    // Initial submit times out -> leaves active record
    let r1 = make_still_req(10, vec![a.clone(), b.clone()], 1344, 768, 100);
    assert!(submit_single_live_still_job(&ws, &r1, Arc::new(AtomicBool::new(false))).is_err());
    assert_eq!(srv.st.lock().unwrap().posts.len(), 1);

    {
        let mut g = srv.st.lock().unwrap();
        g.ready = true;
        g.running.clear();
    }

    // Different seed -> refused
    assert!(submit_single_live_still_job(
        &ws,
        &make_still_req(11, vec![a.clone(), b.clone()], 1344, 768, 2000),
        Arc::new(AtomicBool::new(false))
    )
    .unwrap_err()
    .contains("seed"));

    // Swapped reference image order [B, A] -> refused
    assert!(submit_single_live_still_job(
        &ws,
        &make_still_req(10, vec![b.clone(), a.clone()], 1344, 768, 2000),
        Arc::new(AtomicBool::new(false))
    )
    .unwrap_err()
    .contains("role-bound"));

    // Different dimensions -> refused
    assert!(submit_single_live_still_job(
        &ws,
        &make_still_req(10, vec![a.clone(), b.clone()], 768, 1344, 2000),
        Arc::new(AtomicBool::new(false))
    )
    .unwrap_err()
    .contains("width"));

    assert_eq!(srv.st.lock().unwrap().posts.len(), 1);

    // Exact match -> resumes without duplicate POST!
    let rep = submit_single_live_still_job(
        &ws,
        &make_still_req(10, vec![a.clone(), b.clone()], 1344, 768, 3000),
        Arc::new(AtomicBool::new(false)),
    )
    .expect("matching still resume succeeds");
    assert!(rep.resumed_existing_job);
    assert_eq!(srv.st.lock().unwrap().posts.len(), 1);
}

#[test]
fn r22_single_dash_stray_tokens_dup_sheet_resume_and_template_sha() {
    let (ws, missing) = setup_r18_ws("r22_all");
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));
    let srv = R18Server::start(90, false);

    let ws_s = ws.display().to_string();
    let ep_s = srv.url();
    let p_a = ws.join("media/dup.png");
    fs::create_dir_all(ws.join("media")).unwrap();
    fs::write(&p_a, minimal_png([9, 8, 7])).unwrap();
    let a_s = p_a.display().to_string();

    // R22 P1-1: Single-hyphen `-dry-run`, `-steps 8`, stray `foo.png`, `--jobs j1.json j2.json` -> exit 2, 0 POSTs
    let bad_cli: &[&[&str]] = &[
        &["render-batch-queue", "--root", &ws_s, "--jobs", "j1.json", "-dry-run"],
        &["render-batch-queue", "--root", &ws_s, "--jobs", "j1.json", "j2.json"],
        &["live-gpu-shot", "--root", &ws_s, "--shot", SAMPLE_SHOT1_ID, "--confirm-single-click", "-dry-run", "--endpoint", &ep_s],
        &["live-gpu-shot", "--root", &ws_s, "--shot", SAMPLE_SHOT1_ID, "--confirm-single-click", "-steps", "8", "--dry-run"],
        &["live-gpu-shot", "--root", &ws_s, "--shot", SAMPLE_SHOT1_ID, "--confirm-single-click", "foo.png", "--dry-run"],
        &["live-gpu-still", "--root", &ws_s, "--shot", SAMPLE_SHOT1_ID, "--change", "x", "--image", &a_s, "--confirm-single-click", "-dry-run", "--endpoint", &ep_s],
    ];
    for argv in bad_cli {
        let owned: Vec<String> = argv.iter().map(|s| (*s).to_string()).collect();
        let out = vcue_core::commands::run_cli_outcome(&owned);
        assert_eq!(out.exit_code, 2, "must reject {:?}: {}", argv, out.human_text);
    }
    assert_eq!(srv.st.lock().unwrap().posts.len(), 0);

    // R22 P2-1 + P2-2: Sheet with duplicate image in `face` & `front` + external workflow template
    let dup_sha = sha256_file(&p_a).unwrap();
    let (mut proj, hist) = v4_workflow::load_v4_workspace(&ws).unwrap();
    let sid = proj.sheets[0].id.clone();
    let dup_ref = FileRef { path: "media/dup.png".to_string(), sha256: dup_sha };
    proj.sheets[0].views.face = Some(dup_ref.clone());
    proj.sheets[0].views.front = Some(dup_ref);
    proj.shot_mut(SAMPLE_SHOT1_ID).unwrap().sheet_ids = vec![sid];
    v4_workflow::save_v4_workspace_pair(&ws, &proj, &hist).unwrap();

    let tpl4 = ws.join("tpl4.json");
    let tpl8 = ws.join("tpl8.json");
    let mk_tpl = |steps: u32| json!({
        "1": {"class_type": "CheckpointLoaderSimple", "inputs": {"ckpt_name": "m.safetensors"}},
        "2": {"class_type": "CLIPTextEncode", "inputs": {"clip": ["1", 1], "text": "{{prompt}}"}},
        "3": {"class_type": "KSampler", "inputs": {"model": ["1", 0], "positive": ["2", 0], "seed": "{{seed}}", "steps": steps}},
        "4": {"class_type": "SaveVideo", "inputs": {"video": ["3", 0], "filename_prefix": "{{filename_prefix}}"}}
    });
    fs::write(&tpl4, mk_tpl(4).to_string()).unwrap();
    fs::write(&tpl8, mk_tpl(8).to_string()).unwrap();

    let make_tpl_req = |tpl: &Path, wait_ms: u64| {
        let mut r = SingleLiveGpuJobRequest::draft_shot(SAMPLE_SHOT1_ID)
            .with_explicit_user_click()
            .with_approved_endpoint(&ep_s);
        r.workflow_template_path = Some(tpl.to_path_buf());
        r.timeouts.poll_interval = Duration::from_millis(15);
        r.timeouts.max_wait = Duration::from_millis(wait_ms);
        r
    };

    // Initial submit with tpl4 times out -> keeps active record
    assert!(submit_single_live_gpu_job(&ws, &make_tpl_req(&tpl4, 100), Arc::new(AtomicBool::new(false))).is_err());
    assert_eq!(srv.st.lock().unwrap().posts.len(), 1);
    { let mut g = srv.st.lock().unwrap(); g.ready = true; g.running.clear(); }

    // P2-2: Changing template from tpl4 -> tpl8 MUST refuse resume!
    let diff_tpl = submit_single_live_gpu_job(&ws, &make_tpl_req(&tpl8, 2000), Arc::new(AtomicBool::new(false)));
    assert!(diff_tpl.is_err(), "changed workflow template must refuse resume");
    assert_eq!(srv.st.lock().unwrap().posts.len(), 1);

    // P2-1: Same request with duplicate sheet views & tpl4 MUST resume cleanly!
    let ok_res = submit_single_live_gpu_job(&ws, &make_tpl_req(&tpl4, 3000), Arc::new(AtomicBool::new(false)))
        .expect("duplicate sheet views with same template must resume cleanly");
    assert!(ok_res.resumed_existing_job);
    assert_eq!(srv.st.lock().unwrap().posts.len(), 1);
}
