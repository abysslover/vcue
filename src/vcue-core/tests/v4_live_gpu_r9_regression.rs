//! Strict `assert!`-enforced R9 security regression tests covering the final P0 (`g1` + `h1`),
//! pre-send TCP connect-refused cleanup, explicit user discard (`--discard-active`), and P2
//! resume UX clarity:
//! - `r9_h1_uncertain_post_timeout_late_arrival_blocks_duplicate_even_when_queue_history_empty`
//! - `r9_g1_queue_then_history_order_prevents_completion_race_duplicate`
//! - `r9_pre_send_tcp_connect_refused_clears_active_record`
//! - `r9_explicit_discard_clears_uncertain_active_record`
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
        let td = std::env::temp_dir().join(format!("vcue_t_r9_{}", std::process::id()));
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
struct R9ServerState {
    log: Vec<String>,
    posts: Vec<(String, Value)>,
    ready: bool,
    late_ms: u64,
    finish_race_on_queue: bool,
    finish_race_on_history: bool,
    running: Vec<String>,
    interrupts: Vec<String>,
    queue_deletes: Vec<String>,
    mp4: Vec<u8>,
}

struct R9FakeServer {
    port: u16,
    st: Arc<Mutex<R9ServerState>>,
    stop: Arc<AtomicBool>,
}

impl R9FakeServer {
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
                11,
                SynthTierStyle::Draft,
                "r9".to_string(),
            ),
        )
        .unwrap();
        let st = Arc::new(Mutex::new(R9ServerState {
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
                        thread::spawn(move || serve_r9(c, st));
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
}

impl Drop for R9FakeServer {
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

fn serve_r9(mut c: TcpStream, st: Arc<Mutex<R9ServerState>>) {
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
        if g.finish_race_on_queue {
            // Simulate job completing right at the /queue -> /history boundary:
            // /queue reports empty while job atomically moves to history (`ready = true`).
            g.finish_race_on_queue = false;
            g.running.clear();
            g.ready = true;
            send_http(
                &mut c,
                200,
                "application/json",
                br#"{"queue_running":[],"queue_pending":[]}"#,
            );
            return;
        }
        let run: Vec<Value> = g.running.iter().map(|i| json!([1, i, {}, {}, []])).collect();
        send_http(
            &mut c,
            200,
            "application/json",
            json!({ "queue_running": run, "queue_pending": [] })
                .to_string()
                .as_bytes(),
        );
        return;
    }
    if line.starts_with("POST /queue") {
        let bs = String::from_utf8_lossy(body).into_owned();
        g.queue_deletes.push(bs);
        send_http(&mut c, 200, "application/json", b"{}");
        return;
    }
    if line.starts_with("POST /interrupt") {
        let bs = String::from_utf8_lossy(body).into_owned();
        g.interrupts.push(bs.clone());
        let v: Value = serde_json::from_str(&bs).unwrap_or(json!({}));
        if let Some(pid) = v["prompt_id"].as_str() {
            g.running.retain(|id| id != pid);
        }
        send_http(&mut c, 200, "text/plain", b"");
        return;
    }
    if line.starts_with("POST /prompt") {
        let v: Value = serde_json::from_slice(body).unwrap();
        let id = v["prompt_id"].as_str().unwrap().to_string();
        if g.late_ms > 0 {
            // Simulate slow server parsing/delay BEFORE enqueueing into posts/running (`h1`)!
            let ms = g.late_ms;
            drop(g);
            thread::sleep(Duration::from_millis(ms));
            g = st.lock().unwrap();
        }
        g.posts.push((id.clone(), v));
        g.running.push(id.clone());
        drop(g);
        let resp = json!({ "prompt_id": id, "number": 1, "node_errors": {} }).to_string();
        send_http(&mut c, 200, "application/json", resp.as_bytes());
        return;
    }
    if line.starts_with("GET /history/") {
        if g.finish_race_on_history {
            g.finish_race_on_history = false;
            send_http(&mut c, 200, "application/json", b"{}");
            g.running.clear();
            g.ready = true;
            return;
        }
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
        "vcue_r9_reg_{tag}_{}_{}",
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

fn make_req(url: &str, shot: &str, wait_ms: u64) -> SingleLiveGpuJobRequest {
    let mut r = SingleLiveGpuJobRequest::draft_shot(shot)
        .with_explicit_user_click()
        .with_approved_endpoint(url);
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
fn r9_h1_uncertain_post_timeout_late_arrival_blocks_duplicate_even_when_queue_history_empty() {
    let d = proj("h1");
    let missing = d.join("no_policy.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

    let s = R9FakeServer::start(SAMPLE_SHOT1_FRAMES, false);
    s.st.lock().unwrap().late_ms = 1200;

    let mut r1 = make_req(&s.url(), SAMPLE_SHOT1_ID, 400);
    r1.timeouts.read_timeout = Duration::from_millis(250);

    // 1. First click sends POST /prompt, then times out BEFORE server finishes parsing/enqueuing!
    let err1 = run_job(&d, &r1).unwrap_err();
    assert!(
        err1.contains("timeout") || err1.contains("uncertain"),
        "expected timeout/uncertain error, got: {err1}"
    );
    let rec1 = inspect_active_live_gpu_job(&d)
        .unwrap()
        .expect("R9 h1: active record MUST remain after post-send timeout");
    assert_eq!(rec1.submission_state, LIVE_GPU_SUBMISSION_UNCERTAIN);
    assert_eq!(
        s.posts().len(),
        0,
        "server has not finished enqueuing the delayed 1st POST yet"
    );

    // 2. Immediate re-click BEFORE late_ms elapses: BOTH /queue and /history are EMPTY!
    //    MUST fail closed, MUST keep live_gpu_active.json, MUST NOT submit a 2nd POST!
    s.st.lock().unwrap().late_ms = 0;
    let err2 = run_job(&d, &make_req(&s.url(), SAMPLE_SHOT1_ID, 400)).unwrap_err();
    assert!(
        err2.contains("fail-closed") && err2.contains("submission_uncertain") && err2.contains("--discard-active"),
        "R9 h1: re-click must fail-closed with clear guidance, got: {err2}"
    );
    assert!(
        active_exists(&d),
        "R9 h1: MUST NOT delete live_gpu_active.json while submission_uncertain"
    );

    // 3. Cancel attempt while submission_uncertain and not yet in /queue MUST send targeted
    //    delete + interrupt AND MUST KEEP live_gpu_active.json so late arrival is not orphaned!
    let cancel_rep = cancel_active_live_gpu_job(&d, &s.url(), r1.timeouts).unwrap();
    assert!(cancel_rep.had_active_job);
    assert!(!cancel_rep.active_record_cleared);
    assert!(
        active_exists(&d),
        "R9 h1: cancel on uncertain record not in /queue MUST keep live_gpu_active.json"
    );
    {
        let g = s.st.lock().unwrap();
        assert!(!g.queue_deletes.is_empty(), "must send targeted /queue delete");
        assert!(!g.interrupts.is_empty(), "must send targeted /interrupt");
        let iv: Value = serde_json::from_str(&g.interrupts[0]).unwrap();
        assert_eq!(iv["prompt_id"], rec1.prompt_id);
    }

    // 4. Wait for the delayed 1st POST /prompt to finally arrive on the server!
    let t0 = Instant::now();
    while s.posts().len() < 1 {
        assert!(t0.elapsed().as_secs() < 5, "delayed 1st POST never arrived");
        thread::sleep(Duration::from_millis(20));
    }
    thread::sleep(Duration::from_millis(150));
    assert_eq!(
        s.posts().len(),
        1,
        "R9 h1: total server POST /prompt count MUST be strictly 1 (zero duplicate!)"
    );

    // 5. Once the late-arriving job completes, re-clicking collects it cleanly (still 1 total POST!)
    s.st.lock().unwrap().ready = true;
    let rep = run_job(&d, &make_req(&s.url(), SAMPLE_SHOT1_ID, 3000))
        .expect("late-arriving job should be collected on resume");
    assert!(rep.resumed_existing_job);
    assert_eq!(s.posts().len(), 1);
    assert!(!active_exists(&d));
}

#[test]
fn r9_g1_queue_then_history_order_prevents_completion_race_duplicate() {
    let missing = ws("g1_pol").join("no_policy.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

    // Part A: Job finishes right between GET /queue (empty) and GET /history (completed).
    //         Checking /queue FIRST then /history SECOND catches completion with 1 total POST!
    {
        let d = proj("g1_queue_to_history");
        let s = R9FakeServer::start(SAMPLE_SHOT1_FRAMES, false);
        assert!(run_job(&d, &make_req(&s.url(), SAMPLE_SHOT1_ID, 150)).is_err());
        assert_eq!(s.posts().len(), 1);
        let rec = inspect_active_live_gpu_job(&d).unwrap().unwrap();
        assert_eq!(rec.submission_state, LIVE_GPU_SUBMISSION_CONFIRMED);

        // Drain any trailing GET /history/ log from the timed-out first call before snapshotting
        let mut prev_log_len = s.st.lock().unwrap().log.len();
        for _ in 0..8 {
            thread::sleep(Duration::from_millis(25));
            let now_len = s.st.lock().unwrap().log.len();
            if now_len == prev_log_len {
                break;
            }
            prev_log_len = now_len;
        }
        let log_before = s.st.lock().unwrap().log.len();
        s.st.lock().unwrap().finish_race_on_queue = true;

        let rep = run_job(&d, &make_req(&s.url(), SAMPLE_SHOT1_ID, 3000))
            .expect("R9 g1: /queue -> /history order must find completed job");
        assert!(rep.resumed_existing_job);
        assert_eq!(
            s.posts().len(),
            1,
            "R9 g1: MUST NOT submit duplicate POST /prompt on completion race"
        );
        assert!(!active_exists(&d));

        let check_log: Vec<String> = s.st.lock().unwrap().log[log_before..].to_vec();
        let q_idx = check_log
            .iter()
            .position(|l| l.starts_with("GET /queue"))
            .expect("must query GET /queue");
        let h_idx = check_log
            .iter()
            .position(|l| l.starts_with("GET /history/"))
            .expect("must query GET /history/");
        assert!(
            q_idx < h_idx,
            "R9 g1: GET /queue MUST be queried BEFORE GET /history/ (log={check_log:?})"
        );
    }

    // Part B: Reviewer's exact g1 probe (job still in /queue, first GET /history returns {} and
    //         atomically transitions running -> ready). Checking /queue FIRST finds it immediately!
    {
        let d = proj("g1_reviewer_probe");
        let s = R9FakeServer::start(SAMPLE_SHOT1_FRAMES, false);
        assert!(run_job(&d, &make_req(&s.url(), SAMPLE_SHOT1_ID, 150)).is_err());
        assert_eq!(s.posts().len(), 1);

        s.st.lock().unwrap().finish_race_on_history = true;
        let rep = run_job(&d, &make_req(&s.url(), SAMPLE_SHOT1_ID, 3000))
            .expect("R9 g1 reviewer probe must collect completed job");
        assert!(rep.resumed_existing_job);
        assert_eq!(s.posts().len(), 1);
        assert!(!active_exists(&d));
    }
}

#[test]
fn r9_pre_send_tcp_connect_refused_clears_active_record() {
    let d = proj("connect_refused");
    let missing = d.join("no_policy.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

    // Allocate an ephemeral port and close it immediately so TCP connect is refused before send
    let dead_port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let p = l.local_addr().unwrap().port();
        assert_ne!(p, 18191);
        p
    };
    let dead_url = format!("http://127.0.0.1:{dead_port}");

    let err = run_job(&d, &make_req(&dead_url, SAMPLE_SHOT1_ID, 2000)).unwrap_err();
    assert!(
        err.contains("connect"),
        "expected TCP connect failure error, got: {err}"
    );
    assert!(
        !active_exists(&d),
        "pre-send TCP connect refused MUST clear work/live_gpu_active.json so workspace is not wedged"
    );

    // Workspace is immediately usable once a live server is reachable
    let live_srv = R9FakeServer::start(SAMPLE_SHOT1_FRAMES, true);
    let rep = run_job(&d, &make_req(&live_srv.url(), SAMPLE_SHOT1_ID, 3000))
        .expect("workspace must not be wedged after pre-send connect failure");
    assert!(!rep.resumed_existing_job);
    assert_eq!(live_srv.posts().len(), 1);
    assert!(!active_exists(&d));
}

#[test]
fn r9_explicit_discard_clears_uncertain_active_record() {
    let d = proj("discard");
    let missing = d.join("no_policy.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

    // 1. Produce an uncertain active record via delayed POST timeout
    let s = R9FakeServer::start(SAMPLE_SHOT1_FRAMES, false);
    s.st.lock().unwrap().late_ms = 600;
    let mut r = make_req(&s.url(), SAMPLE_SHOT1_ID, 400);
    r.timeouts.read_timeout = Duration::from_millis(120);
    r.prompt_override = Some("ORIG-PROMPT".into());
    assert!(run_job(&d, &r).is_err());
    let active = inspect_active_live_gpu_job(&d)
        .unwrap()
        .expect("uncertain active record must exist");
    assert_eq!(active.submission_state, LIVE_GPU_SUBMISSION_UNCERTAIN);

    // 2. Wait for delayed POST to land, then verify P2 UX hint on prompt/tier mismatch!
    let t0 = Instant::now();
    while s.posts().len() < 1 {
        assert!(t0.elapsed().as_secs() < 5);
        thread::sleep(Duration::from_millis(15));
    }
    let mut r_mismatch = make_req(&s.url(), SAMPLE_SHOT1_ID, 400);
    r_mismatch.prompt_override = Some("CHANGED-PROMPT".into());
    let mismatch_err = run_job(&d, &r_mismatch).unwrap_err();
    assert!(mismatch_err.contains("mismatch"), "err={mismatch_err}");
    assert!(
        mismatch_err.contains("이전 결과 받기") && mismatch_err.contains("--discard-active"),
        "P2 UX hint must explain collecting previous result or discarding: {mismatch_err}"
    );
    assert!(
        !mismatch_err.contains("wait or cancel"),
        "vague 'wait or cancel' must be replaced: {mismatch_err}"
    );

    // 3. Explicit discard with explicit_user_confirmed=false MUST refuse and keep active record
    let err_unconfirmed = discard_active_live_gpu_record(&d, false).unwrap_err();
    assert!(err_unconfirmed.contains("refused"), "err={err_unconfirmed}");
    assert!(active_exists(&d));

    // 4. CLI --discard-active without --confirm-single-click MUST refuse
    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(d.clone()),
    };
    let cli_refused = dispatch("live-gpu-shot", &json!({ "discard_active": true }), &opts);
    assert!(!cli_refused.ok);
    assert_eq!(cli_refused.exit_code, 2);
    assert!(active_exists(&d));

    // 5. CLI --discard-active --confirm-single-click --dry-run succeeds without deleting
    let opts_dry = DispatchOptions {
        json: true,
        dry_run: true,
        root: Some(d.clone()),
    };
    let cli_dry = dispatch(
        "live-gpu-shot",
        &json!({ "discard_active": true, "confirm_single_click": true }),
        &opts_dry,
    );
    assert!(cli_dry.ok);
    assert_eq!(cli_dry.data["had_active_job"], true);
    assert!(active_exists(&d));

    // 6. Explicit discard with explicit_user_confirmed=true cleanly removes active record
    assert_eq!(discard_active_live_gpu_record(&d, true).unwrap(), true);
    assert!(!active_exists(&d));
    assert_eq!(discard_active_live_gpu_record(&d, true).unwrap(), false);

    // 7. CLI --discard-active --confirm-single-click also clears a fresh active record
    s.st.lock().unwrap().late_ms = 0;
    assert!(run_job(&d, &make_req(&s.url(), SAMPLE_SHOT1_ID, 120)).is_err());
    assert!(active_exists(&d));
    let cli_ok = dispatch(
        "live-gpu-shot",
        &json!({ "discard_active": true, "confirm_single_click": true }),
        &opts,
    );
    assert!(cli_ok.ok, "CLI discard failed: {}", cli_ok.human_text);
    assert_eq!(cli_ok.data["discarded"], true);
    assert!(!active_exists(&d));
}

#[test]
fn r10_j1_connect_fails_after_upload_at_prompt_clears_active_record() {
    let d = proj("j1_post_connect_fail");
    let missing = d.join("no_policy.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

    // Accept ONLY the single /upload/image request, then close the listener so POST /prompt
    // fails at TCP connect before any prompt bytes reach the server (Reviewer R10 probe j1).
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_after_upload_port = listener.local_addr().unwrap().port();
    assert_ne!(dead_after_upload_port, 18191);
    let upload_seen = Arc::new(AtomicBool::new(false));
    let upload_seen_srv = Arc::clone(&upload_seen);
    let srv_thread = thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        drop(listener);
        let mut buf = Vec::new();
        let mut tmp = [0u8; 8192];
        loop {
            let n = conn.read(&mut tmp).unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let hd = String::from_utf8_lossy(&buf[..i + 4]).into_owned();
                let req_line = hd.lines().next().unwrap_or("");
                if req_line.starts_with("POST /upload") {
                    upload_seen_srv.store(true, Ordering::SeqCst);
                }
                let cl = hd
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|v| v.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                if buf.len() >= i + 4 + cl {
                    break;
                }
            }
        }
        send_http(
            &mut conn,
            200,
            "application/json",
            br#"{"name":"uploaded_ref.png","subfolder":"","type":"input"}"#,
        );
    });

    let j1_url = format!("http://127.0.0.1:{dead_after_upload_port}");
    let err = run_job(&d, &make_req(&j1_url, SAMPLE_SHOT1_ID, 2000)).unwrap_err();
    srv_thread.join().unwrap();
    assert!(
        upload_seen.load(Ordering::SeqCst),
        "R10 j1: server must have handled the /upload/image request before closing"
    );
    assert!(
        err.contains("connect"),
        "R10 j1: expected TCP connect error at POST /prompt stage, got: {err}"
    );
    assert!(
        !active_exists(&d),
        "R10 j1: pre-send connect failure at POST /prompt MUST clear work/live_gpu_active.json"
    );

    // Next real submission succeeds immediately with zero wedge
    let live_srv = R9FakeServer::start(SAMPLE_SHOT1_FRAMES, true);
    let rep = run_job(&d, &make_req(&live_srv.url(), SAMPLE_SHOT1_ID, 3000))
        .expect("R10 j1: workspace must accept new job cleanly after POST connect failure");
    assert!(!rep.resumed_existing_job);
    assert_eq!(live_srv.posts().len(), 1);
    assert!(!active_exists(&d));
}

#[test]
fn r10_unified_workspace_lock_serializes_live_gpu_and_gui_merge_without_deadlock_or_loss() {
    let d = proj("unified_lock");
    let missing = d.join("no_policy.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

    // Simulate an open GUI/Web Studio snapshot taken BEFORE the live GPU job commits
    let (mut gui_proj, mut gui_hist) = load_v4_workspace(&d).unwrap();
    let base_proj = gui_proj.clone();
    let expected_sha = workspace_project_sha256(&d).expect("initial project sha");

    let srv = R9FakeServer::start(SAMPLE_SHOT1_FRAMES, false);
    let req = make_req(&srv.url(), SAMPLE_SHOT1_ID, 10_000);
    let d_gpu = d.clone();
    let gpu_handle = thread::spawn(move || run_job(&d_gpu, &req));

    // Wait until POST /prompt arrives on server, then unblock completion and concurrently run
    // GUI/Web 3-way merge save under the SAME unified `work/.vcue_workspace.lock` (flock + Mutex)
    let t0 = Instant::now();
    while srv.posts().len() < 1 {
        assert!(t0.elapsed().as_secs() < 5);
        thread::sleep(Duration::from_millis(10));
    }
    srv.st.lock().unwrap().ready = true;

    gui_proj.lines[0].text = "Concurrent GUI edit during live GPU save".to_string();
    let d_gui = d.clone();
    let gui_handle = thread::spawn(move || {
        save_v4_workspace_pair_merging_disk(
            &d_gui,
            Some(&base_proj),
            Some(&expected_sha),
            &mut gui_proj,
            &mut gui_hist,
        )
    });

    let gpu_rep = gpu_handle
        .join()
        .expect("gpu thread must not panic or deadlock")
        .expect("live GPU submit must succeed without self-deadlock");
    let new_sha = gui_handle
        .join()
        .expect("gui merge thread must not panic or deadlock")
        .expect("GUI merge save must succeed under unified flock");
    assert!(!new_sha.is_empty());

    // Verify unified lockfile exists and legacy separate mutation lockfile is NEVER created
    assert!(
        d.join("work/.vcue_workspace.lock").is_file(),
        "unified lockfile work/.vcue_workspace.lock must be used"
    );
    assert!(
        !d.join("work/.vcue_workspace_mutation.lock").exists(),
        "legacy work/.vcue_workspace_mutation.lock must NOT exist"
    );

    // Both the live GPU take AND the concurrent GUI dialogue edit MUST survive together
    let (final_proj, _) = load_v4_workspace(&d).unwrap();
    assert!(
        final_proj.take(&gpu_rep.take_id).is_some(),
        "live GPU take '{}' must survive concurrent GUI merge save",
        gpu_rep.take_id
    );
    assert_eq!(
        final_proj.lines[0].text, "Concurrent GUI edit during live GPU save",
        "concurrent GUI dialogue edit must survive live GPU reload-merge-save"
    );
}
