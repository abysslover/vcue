//! Strict `assert!`-enforced R8 security regression tests covering:
//! - `r8_f1_prompt_reply_timeout_keeps_active_and_blocks_duplicate_post` (P0-A)
//! - `r8_f2_queue_error_on_reclick_fails_closed_no_duplicate_post` (P0-A)
//! - `r8_f3_transient_history_500_keeps_active_and_blocks_duplicate_post` (P0-A)
//! - `r8_f4_targeted_interrupt_body_never_kills_other_user_job` (P0-B)
//! - `r8_f5_resume_rejects_mismatched_prompt_or_tier_and_preserves_original_metadata` (P1-3)
//! - `r8_f6_cancel_during_slow_prompt_sends_targeted_interrupt_with_client_id` (P0-A + P0-B)
//! - `r8_f8_unwired_load_image_reports_guidance_used_false` (P1-1 + P1-2)
//! - `r8_policy_approved_endpoint_allows_single_configured_port_and_permanently_blocks_18191`
//!
//! Uses ONLY `std::env::temp_dir()`, generic names, and ephemeral `127.0.0.1:0` fake servers
//! (`assert_ne!(port, 18191)`).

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
use vcue_core::*;
use vcue_job::*;
use vcue_model::*;
use vcue_splice::*;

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
        let td = std::env::temp_dir().join(format!("vcue_t_r8_{}", std::process::id()));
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

#[derive(Default)]
struct R8ServerState {
    log: Vec<String>,
    posts: Vec<(String, Value)>,
    ready: bool,
    slow_prompt_ms: u64,
    fail_hist: u32,
    fail_queue: bool,
    race_other: bool,
    refuse_interrupt_clear: bool,
    running: Vec<String>,
    interrupts: Vec<String>,
    killed: Vec<String>,
    uploads: u32,
    mp4: Vec<u8>,
}

struct R8FakeServer {
    port: u16,
    st: Arc<Mutex<R8ServerState>>,
    stop: Arc<AtomicBool>,
}

impl R8FakeServer {
    fn start(frames: u32, ready: bool) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert_ne!(port, 18191, "tests must NEVER bind real :18191");
        l.set_nonblocking(true).unwrap();

        let d = ws("mp4");
        let p = d.join("o.mp4");
        synthesize_shot_mp4(
            &p,
            &SynthVisualSpec::new(
                SAMPLE_WIDTH,
                SAMPLE_HEIGHT,
                SAMPLE_FPS,
                frames,
                7,
                SynthTierStyle::Draft,
                "r8".to_string(),
            ),
        )
        .unwrap();
        let st = Arc::new(Mutex::new(R8ServerState {
            ready,
            mp4: fs::read(&p).unwrap(),
            ..Default::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (st2, stop2) = (Arc::clone(&st), Arc::clone(&stop));
        thread::spawn(move || {
            while !stop2.load(Ordering::SeqCst) {
                match l.accept() {
                    Ok((c, _)) => {
                        let st = Arc::clone(&st2);
                        thread::spawn(move || serve_r8(c, st));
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

    fn posts(&self) -> Vec<String> {
        self.st.lock().unwrap().posts.iter().map(|p| p.0.clone()).collect()
    }

    fn wait_post(&self, n: usize) {
        let t = Instant::now();
        while self.posts().len() < n {
            assert!(t.elapsed().as_secs() < 15, "timed out waiting for {n} POST /prompt");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for R8FakeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn send_http(s: &mut TcpStream, code: u16, ct: &str, body: &[u8]) {
    let hdr = format!(
        "HTTP/1.1 {code} X\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(hdr.as_bytes());
    let _ = s.write_all(body);
}

fn serve_r8(mut c: TcpStream, st: Arc<Mutex<R8ServerState>>) {
    let _ = c.set_read_timeout(Some(Duration::from_secs(5)));
    let mut b = Vec::new();
    let mut t = [0u8; 8192];
    let he = loop {
        match c.read(&mut t) {
            Ok(0) => return,
            Ok(n) => {
                b.extend_from_slice(&t[..n]);
                if let Some(i) = b.windows(4).position(|w| w == b"\r\n\r\n") {
                    break i + 4;
                }
            }
            Err(_) => return,
        }
    };
    let h = String::from_utf8_lossy(&b[..he]).into_owned();
    let len: usize = h
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse().ok())
                .flatten()
        })
        .unwrap_or(0);
    while b.len() < he + len {
        match c.read(&mut t) {
            Ok(0) => break,
            Ok(n) => b.extend_from_slice(&t[..n]),
            Err(_) => return,
        }
    }
    let body = &b[he..(he + len).min(b.len())];
    let line = h.lines().next().unwrap_or("").to_string();
    let mut g = st.lock().unwrap();
    g.log.push(line.clone());

    if line.starts_with("GET /queue") {
        if g.fail_queue {
            send_http(&mut c, 500, "text/plain", b"busy");
            return;
        }
        let run: Vec<Value> = g.running.iter().map(|i| json!([1, i, {}, {}, []])).collect();
        send_http(
            &mut c,
            200,
            "application/json",
            json!({ "queue_running": run, "queue_pending": [] }).to_string().as_bytes(),
        );
        if g.race_other {
            g.running = vec!["OTHER-USER-JOB".into()];
            g.race_other = false;
        }
        return;
    }
    if line.starts_with("POST /interrupt") {
        let bs = String::from_utf8_lossy(body).into_owned();
        g.interrupts.push(bs.clone());
        let v: Value = serde_json::from_str(&bs).unwrap_or(json!({}));
        let tgt = v["prompt_id"].as_str().map(str::to_string);
        if !g.refuse_interrupt_clear {
            let r = g.running.clone();
            match tgt {
                None => {
                    g.killed.extend(r);
                    g.running.clear();
                }
                Some(ref pid) if r.contains(pid) => {
                    g.killed.push(pid.clone());
                    g.running.retain(|id| id != pid);
                }
                Some(_) => {}
            }
        }
        send_http(&mut c, 200, "text/plain", b"");
        return;
    }
    if line.starts_with("POST /upload") {
        g.uploads += 1;
        let n = format!("up{}.png", g.uploads);
        send_http(
            &mut c,
            200,
            "application/json",
            json!({ "name": n, "subfolder": "", "type": "input" }).to_string().as_bytes(),
        );
        return;
    }
    if line.starts_with("GET /history") && g.fail_hist > 0 {
        g.fail_hist -= 1;
        send_http(&mut c, 500, "text/plain", b"err");
        return;
    }
    if line.starts_with("POST /prompt") {
        let v: Value = serde_json::from_slice(body).unwrap();
        let id = v["prompt_id"].as_str().unwrap().to_string();
        g.posts.push((id.clone(), v));
        g.running.push(id.clone());
        if g.slow_prompt_ms > 0 {
            let ms = g.slow_prompt_ms;
            drop(g);
            thread::sleep(Duration::from_millis(ms));
        } else {
            drop(g);
        }
        let resp = json!({ "prompt_id": id, "number": 1, "node_errors": {} }).to_string();
        send_http(&mut c, 200, "application/json", resp.as_bytes());
        return;
    }
    if line.starts_with("GET /history/") {
        let id = line.split_whitespace().nth(1).unwrap()["/history/".len()..].to_string();
        let r = if g.ready && g.posts.iter().any(|p| p.0 == id) {
            json!({
                id.as_str(): {
                    "status": { "status_str": "success", "completed": true, "messages": [["execution_start", {"prompt_id": id.as_str(), "timestamp": 1_735_400_000_000u64}], ["execution_success", {"prompt_id": id.as_str(), "timestamp": 1_735_400_010_500u64}]] },
                    "outputs": { "8": { "videos": [{ "filename": "o.mp4", "subfolder": "", "type": "output" }] } }
                }
            })
        } else {
            json!({})
        };
        send_http(&mut c, 200, "application/json", r.to_string().as_bytes());
        return;
    }
    if line.starts_with("GET /view") {
        let m = g.mp4.clone();
        send_http(&mut c, 200, "video/mp4", &m);
        return;
    }
    send_http(&mut c, 200, "application/json", b"{}");
}

fn ws(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(1);
    let d = std::env::temp_dir().join(format!(
        "vcue_r8_reg_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn proj(tag: &str) -> PathBuf {
    let d = ws(tag);
    create_gen09_sample_project(&d).unwrap();
    let mut c = ModelCatalog::default_pre_gpu();
    c.allow_live_gpu = true;
    c.save_atomic(d.join(MODELS_V1_FILENAME)).unwrap();
    d
}

fn make_req(s: &R8FakeServer, shot: &str, wait_ms: u64) -> SingleLiveGpuJobRequest {
    let mut r = SingleLiveGpuJobRequest::draft_shot(shot)
        .with_explicit_user_click()
        .with_approved_endpoint(s.url());
    r.timeouts = LiveGpuTimeouts {
        connect_timeout: Duration::from_secs(2),
        read_timeout: Duration::from_secs(5),
        poll_interval: Duration::from_millis(15),
        max_wait: Duration::from_millis(wait_ms),
    };
    r
}

fn run_job(d: &Path, r: &SingleLiveGpuJobRequest) -> Result<LiveGpuSubmitReport, String> {
    submit_single_live_gpu_job(d, r, Arc::new(AtomicBool::new(false)))
}

fn active_exists(d: &Path) -> bool {
    d.join(LIVE_GPU_ACTIVE_REL_PATH).is_file()
}

#[test]
fn r8_f1_prompt_reply_timeout_keeps_active_and_blocks_duplicate_post() {
    let d = proj("f1");
    let missing = d.join("no_policy.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

    let s = R8FakeServer::start(SAMPLE_SHOT1_FRAMES, false);
    s.st.lock().unwrap().slow_prompt_ms = 900;
    let mut r = make_req(&s, SAMPLE_SHOT1_ID, 2500);
    r.timeouts.read_timeout = Duration::from_millis(200);

    // 1st click times out waiting for POST /prompt reply -> MUST keep work/live_gpu_active.json!
    let err1 = run_job(&d, &r).unwrap_err();
    assert!(err1.contains("timeout") || err1.contains("uncertain"), "err1={err1}");
    assert!(active_exists(&d), "P0-A f1: work/live_gpu_active.json MUST remain after POST /prompt timeout");
    assert_eq!(s.posts().len(), 1);

    // Wait for slow POST handler on server to finish; server still runs the job
    thread::sleep(Duration::from_millis(800));
    assert_eq!(s.st.lock().unwrap().running.len(), 1);

    // 2nd click MUST NOT submit a duplicate POST /prompt (resumes and times out while running)
    let mut r2 = make_req(&s, SAMPLE_SHOT1_ID, 180);
    r2.timeouts.read_timeout = Duration::from_secs(2);
    let err2 = run_job(&d, &r2).unwrap_err();
    assert!(err2.contains("timeout"), "err2={err2}");
    assert_eq!(s.posts().len(), 1, "P0-A f1: re-click MUST NOT submit a 2nd POST /prompt");
    assert!(active_exists(&d));

    // When server completes, 3rd click resumes and finishes cleanly with still ONLY 1 POST /prompt
    s.st.lock().unwrap().ready = true;
    let rep = run_job(&d, &make_req(&s, SAMPLE_SHOT1_ID, 3000)).expect("resumed job completes");
    assert!(rep.resumed_existing_job);
    assert_eq!(s.posts().len(), 1);
    assert!(!active_exists(&d));
}

#[test]
fn r8_f2_queue_error_on_reclick_fails_closed_no_duplicate_post() {
    let d = proj("f2");
    let missing = d.join("no_policy.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

    let s = R8FakeServer::start(SAMPLE_SHOT1_FRAMES, false);
    assert!(run_job(&d, &make_req(&s, SAMPLE_SHOT1_ID, 150)).is_err());
    assert!(active_exists(&d));
    assert_eq!(s.posts().len(), 1);

    // Server /queue returns HTTP 500 on re-click -> MUST fail-closed, keep active, 0 new POSTs!
    s.st.lock().unwrap().fail_queue = true;
    let err = run_job(&d, &make_req(&s, SAMPLE_SHOT1_ID, 300)).unwrap_err();
    assert!(err.contains("fail-closed") || err.contains("/queue"), "err={err}");
    assert!(active_exists(&d), "P0-A f2: active record MUST remain intact when /queue fails");
    assert_eq!(s.posts().len(), 1, "P0-A f2: MUST NEVER submit a 2nd POST /prompt when /queue fails");
}

#[test]
fn r8_f3_transient_history_500_keeps_active_and_blocks_duplicate_post() {
    let d = proj("f3");
    let missing = d.join("no_policy.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

    let s = R8FakeServer::start(SAMPLE_SHOT1_FRAMES, false);
    let r = make_req(&s, SAMPLE_SHOT1_ID, 300);
    let d2 = d.clone();
    let h = thread::spawn(move || run_job(&d2, &r));
    s.wait_post(1);
    s.st.lock().unwrap().fail_hist = 2;

    let err1 = h.join().unwrap().unwrap_err();
    assert!(!err1.is_empty());
    assert!(
        active_exists(&d),
        "P0-A f3: HTTP 500 during /history poll MUST keep work/live_gpu_active.json"
    );
    assert_eq!(s.posts().len(), 1);

    // Persistent 500s on re-click STILL keep active and submit ZERO duplicate POST /prompt!
    s.st.lock().unwrap().fail_hist = 100;
    let err2 = run_job(&d, &make_req(&s, SAMPLE_SHOT1_ID, 200)).unwrap_err();
    assert!(!err2.is_empty());
    assert!(active_exists(&d));
    assert_eq!(s.posts().len(), 1, "P0-A f3: MUST NOT submit a 2nd POST /prompt after /history 500");

    // Once /history recovers and server is ready, re-click collects result with 1 total POST
    {
        let mut g = s.st.lock().unwrap();
        g.fail_hist = 0;
        g.ready = true;
    }
    let rep = run_job(&d, &make_req(&s, SAMPLE_SHOT1_ID, 3000)).expect("recovery succeeds");
    assert!(rep.resumed_existing_job);
    assert_eq!(s.posts().len(), 1);
    assert!(!active_exists(&d));
}

#[test]
fn r8_f4_targeted_interrupt_body_never_kills_other_user_job() {
    let missing = ws("f4_pol").join("no_policy.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

    // Case 1: Normal cancel sends {"prompt_id": "<our id>"} and kills ONLY our job
    {
        let d = proj("f4_normal");
        let s = R8FakeServer::start(SAMPLE_SHOT1_FRAMES, false);
        let cancel = Arc::new(AtomicBool::new(false));
        let r = make_req(&s, SAMPLE_SHOT1_ID, 8000);
        let (c2, d2) = (Arc::clone(&cancel), d.clone());
        let h = thread::spawn(move || submit_single_live_gpu_job(&d2, &r, c2));
        s.wait_post(1);
        let our_id = s.posts()[0].clone();
        cancel.store(true, Ordering::SeqCst);
        assert!(h.join().unwrap().is_err());

        let g = s.st.lock().unwrap();
        assert_eq!(g.interrupts.len(), 1);
        let body: Value = serde_json::from_str(&g.interrupts[0]).unwrap();
        assert_eq!(body["prompt_id"], our_id, "P0-B: /interrupt MUST carry exact prompt_id");
        assert_eq!(g.killed, vec![our_id]);
        assert!(g.running.is_empty());
        assert!(!active_exists(&d));
    }

    // Case 2: TOCTOU race — between GET /queue and POST /interrupt, server switches to OTHER-USER-JOB!
    // Targeted {"prompt_id": "<our id>"} MUST NEVER kill OTHER-USER-JOB!
    {
        let d = proj("f4_race");
        let s = R8FakeServer::start(SAMPLE_SHOT1_FRAMES, false);
        s.st.lock().unwrap().race_other = true;
        let cancel = Arc::new(AtomicBool::new(false));
        let r = make_req(&s, SAMPLE_SHOT1_ID, 8000);
        let (c2, d2) = (Arc::clone(&cancel), d.clone());
        let h = thread::spawn(move || submit_single_live_gpu_job(&d2, &r, c2));
        s.wait_post(1);
        let our_id = s.posts()[0].clone();
        cancel.store(true, Ordering::SeqCst);
        assert!(h.join().unwrap().is_err());

        let g = s.st.lock().unwrap();
        assert_eq!(g.interrupts.len(), 1);
        let body: Value = serde_json::from_str(&g.interrupts[0]).unwrap();
        assert_eq!(body["prompt_id"], our_id, "P0-B: /interrupt body must target ONLY our prompt_id");
        assert!(
            g.killed.is_empty(),
            "P0-B: targeted /interrupt MUST NOT kill OTHER-USER-JOB (killed={:?})",
            g.killed
        );
        assert_eq!(
            g.running,
            vec!["OTHER-USER-JOB".to_string()],
            "P0-B: OTHER-USER-JOB must remain running untouched"
        );
    }
}

#[test]
fn r8_f5_resume_rejects_mismatched_prompt_or_tier_and_preserves_original_metadata() {
    let d = proj("f5");
    let missing = d.join("no_policy.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

    let s = R8FakeServer::start(SAMPLE_SHOT1_FRAMES, false);
    let mut r1 = make_req(&s, SAMPLE_SHOT1_ID, 150);
    r1.prompt_override = Some("PROMPT-A".into());
    r1.tier = QualityTier::Draft;
    assert!(run_job(&d, &r1).is_err());
    assert_eq!(s.posts().len(), 1);
    let active = inspect_active_live_gpu_job(&d).unwrap().expect("active job saved");
    assert_eq!(active.prompt, "PROMPT-A");
    assert_eq!(active.tier, "draft");
    assert_ne!(active.seed, 0);
    assert_eq!(active.workflow_sha.len(), 64);
    assert_eq!(active.mode_kind, "shot_video");

    // Server completes original job; now incoming request has DIFFERENT prompt/tier -> MUST refuse!
    s.st.lock().unwrap().ready = true;
    let mut r_bad_prompt = make_req(&s, SAMPLE_SHOT1_ID, 3000);
    r_bad_prompt.prompt_override = Some("PROMPT-B".into());
    r_bad_prompt.tier = QualityTier::Draft;
    let err_p = run_job(&d, &r_bad_prompt).unwrap_err();
    assert!(err_p.contains("mismatch"), "P1-3 must reject mismatched prompt: {err_p}");
    assert!(active_exists(&d));
    assert_eq!(s.posts().len(), 1);

    let mut r_bad_tier = make_req(&s, SAMPLE_SHOT1_ID, 3000);
    r_bad_tier.prompt_override = Some("PROMPT-A".into());
    r_bad_tier.tier = QualityTier::Highlight;
    let err_t = run_job(&d, &r_bad_tier).unwrap_err();
    assert!(err_t.contains("mismatch"), "P1-3 must reject mismatched tier: {err_t}");
    assert!(active_exists(&d));
    assert_eq!(s.posts().len(), 1);

    // Valid resume with matching (shot_id, tier, prompt) succeeds and records ORIGINAL metadata!
    let mut r_ok = make_req(&s, SAMPLE_SHOT1_ID, 3000);
    r_ok.prompt_override = Some("PROMPT-A".into());
    r_ok.tier = QualityTier::Draft;
    let rep = run_job(&d, &r_ok).expect("matching resume must succeed");
    assert!(rep.resumed_existing_job);
    assert_eq!(rep.tier, QualityTier::Draft);
    assert_eq!(s.posts().len(), 1);

    let (p, _) = load_v4_workspace(&d).unwrap();
    let take = p.take(&rep.take_id).expect("resumed take saved");
    assert_eq!(take.quality_tier, Some(QualityTier::Draft));
    let recipe = take.recipe.as_ref().expect("recipe recorded");
    assert_eq!(recipe.prompt, "PROMPT-A");
    assert_eq!(recipe.seed, active.seed);
    assert_eq!(recipe.workflow_sha, active.workflow_sha);
    assert!(!active_exists(&d));
}

#[test]
fn r8_f6_cancel_during_slow_prompt_sends_targeted_interrupt_with_client_id() {
    let missing = ws("f6_pol").join("no_policy.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

    // Case 1: Cancel during slow POST /prompt -> immediately sends targeted /interrupt {"prompt_id": client_id}
    //         and clears active file once server confirms job is gone from /queue.
    {
        let d = proj("f6_confirmed");
        let s = R8FakeServer::start(SAMPLE_SHOT1_FRAMES, false);
        s.st.lock().unwrap().slow_prompt_ms = 800;
        let cancel = Arc::new(AtomicBool::new(false));
        let r = make_req(&s, SAMPLE_SHOT1_ID, 9000);
        let (c2, d2) = (Arc::clone(&cancel), d.clone());
        let h = thread::spawn(move || submit_single_live_gpu_job(&d2, &r, c2));
        s.wait_post(1);
        let client_id = s.posts()[0].clone();
        cancel.store(true, Ordering::SeqCst);

        let err = h.join().unwrap().unwrap_err();
        assert!(err.contains("cancelled"), "err={err}");
        let g = s.st.lock().unwrap();
        assert!(
            !g.interrupts.is_empty(),
            "P0-A f6: cancel during slow POST /prompt MUST send targeted /interrupt"
        );
        let body: Value = serde_json::from_str(&g.interrupts[0]).unwrap();
        assert_eq!(body["prompt_id"], client_id);
        assert!(g.running.is_empty(), "P0-A f6: server job must be interrupted");
        assert!(!active_exists(&d), "confirmed cancel clears active record");
    }

    // Case 2: Server fails to stop job on /interrupt -> VCUE MUST KEEP work/live_gpu_active.json!
    {
        let d = proj("f6_unconfirmed");
        let s = R8FakeServer::start(SAMPLE_SHOT1_FRAMES, false);
        {
            let mut g = s.st.lock().unwrap();
            g.slow_prompt_ms = 800;
            g.refuse_interrupt_clear = true;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let r = make_req(&s, SAMPLE_SHOT1_ID, 9000);
        let (c2, d2) = (Arc::clone(&cancel), d.clone());
        let h = thread::spawn(move || submit_single_live_gpu_job(&d2, &r, c2));
        s.wait_post(1);
        cancel.store(true, Ordering::SeqCst);

        assert!(h.join().unwrap().is_err());
        assert!(
            active_exists(&d),
            "P0-A f6: if server did NOT confirm cancellation, work/live_gpu_active.json MUST be kept"
        );
    }
}

#[test]
fn r8_f8_unwired_load_image_reports_guidance_used_false() {
    let d = proj("f8");
    let missing = d.join("no_policy.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

    let s = R8FakeServer::start(SAMPLE_SHOT1_FRAMES, true);

    // 1. P1-1: Requiring external workflow template refuses dummy fallback graph BEFORE any POST!
    let mut r_prod = make_req(&s, SAMPLE_SHOT1_ID, 5000);
    r_prod.require_external_workflow_template = true;
    let err_tpl = run_job(&d, &r_prod).unwrap_err();
    assert!(err_tpl.contains("workflow template"), "P1-1 err={err_tpl}");
    assert_eq!(s.posts().len(), 0);

    // 2. P1-2: Unwired LoadImage in fallback graph MUST report guidance_used = None (false)!
    let mut r_unwired = make_req(&s, SAMPLE_SHOT1_ID, 5000);
    r_unwired.mode = LiveGpuRenderMode::GuidedI2vOrV2v {
        guidance_path: PathBuf::from("media/shot2_base.mp4"),
    };
    let rep_unwired = run_job(&d, &r_unwired).expect("unwired fallback completes");
    assert!(
        rep_unwired.guidance_used.is_none(),
        "P1-2 f8: unwired LoadImage MUST NOT report guidance_used=Some"
    );
    let unwired_graph = s.st.lock().unwrap().posts[0].1["prompt"].clone();
    assert!(!is_load_image_wired_in_workflow(&unwired_graph));

    // 3. P1-2: External template with LoadImage wired to another node's input (["5", 0])
    //          reports guidance_used = Some(...)!
    let tpl_path = d.join("wired_template.json");
    let wired_tpl = json!({
        "1": { "class_type": "CheckpointLoaderSimple", "inputs": { "ckpt_name": "{{model}}" } },
        "2": { "class_type": "CLIPTextEncode", "inputs": { "text": "{{prompt}}", "clip": ["1", 1] } },
        "5": { "class_type": "LoadImage", "inputs": { "image": "{{guidance_image}}" } },
        "6": { "class_type": "KSampler", "inputs": { "model": ["1", 0], "positive": ["2", 0], "seed": "{{seed}}", "guide": ["5", 0] } },
        "9": { "class_type": "SaveVideo", "inputs": { "video": ["6", 0], "filename_prefix": "{{filename_prefix}}" } }
    });
    fs::write(&tpl_path, serde_json::to_string_pretty(&wired_tpl).unwrap()).unwrap();
    let mut r_wired = make_req(&s, SAMPLE_SHOT1_ID, 5000);
    r_wired.mode = LiveGpuRenderMode::GuidedI2vOrV2v {
        guidance_path: PathBuf::from("media/shot2_base.mp4"),
    };
    r_wired.workflow_template_path = Some(tpl_path);
    r_wired.require_external_workflow_template = true;
    let rep_wired = run_job(&d, &r_wired).expect("wired template completes");
    assert!(
        rep_wired.guidance_used.is_some(),
        "P1-2 f8: wired LoadImage MUST report guidance_used=Some"
    );
    let wired_graph = &s.st.lock().unwrap().posts[1].1["prompt"];
    assert!(is_load_image_wired_in_workflow(wired_graph));
}

#[test]
fn r8_policy_approved_endpoint_allows_single_configured_port_and_permanently_blocks_18191() {
    let d = proj("policy_ep");
    let s1 = R8FakeServer::start(SAMPLE_SHOT1_FRAMES, true);
    let s2 = R8FakeServer::start(SAMPLE_SHOT1_FRAMES, true);
    assert_ne!(s1.port, s2.port);

    // 1. Permanently blocks :18191 and all :18191 loopback/unspecified aliases
    for bad_18191 in [
        "http://127.0.0.1:18191",
        "http://127.0.0.2:18191",
        "http://localhost:18191",
        "http://[::1]:18191",
        "::1:18191",
        "http://0.0.0.0:18191",
        "http://[::]:18191",
    ] {
        assert!(is_forbidden_local_18191_url(bad_18191));
    }

    // 2. Policy configuring :18191 is unconditionally refused
    let pol_18191 = d.join("policy_18191.json");
    fs::write(
        &pol_18191,
        r#"{"reserved_gpus":["reserved-node:gpu7"],"approved_endpoint":"http://127.0.0.1:18191"}"#,
    )
    .unwrap();
    {
        let _env = PolicyEnvGuard::set(None, Some(&pol_18191));
        assert!(load_approved_live_endpoint_from_policy().is_err());
        let mut r = SingleLiveGpuJobRequest::draft_shot(SAMPLE_SHOT1_ID).with_explicit_user_click();
        r.target_endpoint = "http://127.0.0.1:18191".into();
        r.approved_endpoint = "http://127.0.0.1:18191".into();
        assert!(run_job(&d, &r).is_err());
    }

    // 3. Policy configuring ONLY s1.url() allows s1 and refuses s2 AND :18191!
    let pol_s1 = d.join("policy_s1.json");
    fs::write(
        &pol_s1,
        json!({
            "reserved_gpus": ["reserved-node:gpu7"],
            "approved_endpoint": s1.url()
        })
        .to_string(),
    )
    .unwrap();
    {
        let _env = PolicyEnvGuard::set(None, Some(&pol_s1));
        assert_eq!(load_approved_live_endpoint_from_policy().unwrap(), s1.url());
        assert!(validate_approved_live_endpoint_strict(&s1.url(), &s1.url()).is_ok());
        assert!(validate_approved_live_endpoint_strict(&s2.url(), &s2.url()).is_err());
        assert!(validate_approved_live_endpoint_strict("http://127.0.0.1:18191", "http://127.0.0.1:18191").is_err());

        // Attempting s2 (mismatched port) fails closed with 0 posts to s1 or s2!
        let err_mismatch = run_job(&d, &make_req(&s2, SAMPLE_SHOT1_ID, 3000)).unwrap_err();
        assert!(err_mismatch.contains("unapproved") || err_mismatch.contains("policy"), "err={err_mismatch}");
        assert_eq!(s2.posts().len(), 0);
        assert_eq!(s1.posts().len(), 0);

        // Request with empty endpoints automatically resolves to policy's single approved_endpoint (s1)!
        let mut r_auto = SingleLiveGpuJobRequest::draft_shot(SAMPLE_SHOT1_ID).with_explicit_user_click();
        r_auto.timeouts = LiveGpuTimeouts {
            connect_timeout: Duration::from_secs(2),
            read_timeout: Duration::from_secs(5),
            poll_interval: Duration::from_millis(15),
            max_wait: Duration::from_secs(5),
        };
        let rep = run_job(&d, &r_auto).expect("policy-configured approved_endpoint succeeds");
        assert_eq!(s1.posts().len(), 1);
        assert_eq!(s2.posts().len(), 0);
        assert!(rep.take_id.contains("live"));
    }
}
