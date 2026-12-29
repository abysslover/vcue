//! Strict `assert!`-enforced regression suite covering ALL 9 security review probes (`e1`~`e9`):
//! - `e1`: Concurrent edits during render survive 100% intact (reload-merge-save)
//! - `e2`: 3 concurrent clicks produce AT MOST 1 `POST /prompt` (per-workspace lock)
//! - `e3`: Timeout + re-click resumes existing `prompt_id` instead of duplicating `POST /prompt`
//! - `e4`: Cancellation sends targeted `/queue` delete or `/interrupt` (never interrupts foreign jobs)
//! - `e5`: Server-assigned `prompt_id` is persisted, polled, and returned end-to-end
//! - `e6`: Real standard ComfyUI nodes + `POST /upload/image` + external workflow template substitution
//! - `e7`: Frame-count mismatch registers immutable candidate without altering `selected_take_id` or breaking FinalMaster export
//! - `e8`: `gen_08` symlinks, audio/sheet inputs, workspace symlinks, payload re-scan, and fail-closed reserved GPU policy
//! - `e9`: Production strict `:18191`-only endpoint validator + single-use bound `LiveGpuOptInTicket`
//!
//! Uses ONLY `std::env::temp_dir()` (`TMPDIR`), generic hostnames (`reserved-node`), and
//! ephemeral `127.0.0.1:0` fake servers (`assert_ne!(port, 18191)`).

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
        let td = std::env::temp_dir().join(format!("vcue_t_r7_{}", std::process::id()));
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
struct ServerState {
    log: Vec<String>,
    posts: Vec<(String, Value)>,
    uploads: Vec<String>,
    running: Vec<String>,
    pending: Vec<String>,
    deleted: Vec<String>,
    interrupt_count: usize,
    ready: bool,
    own_id: Option<String>,
    put_new_job_pending: bool,
    fail_upload: bool,
    mp4: Vec<u8>,
    history: BTreeMap<String, Value>,
}

struct StrictComfyServer {
    port: u16,
    st: Arc<Mutex<ServerState>>,
    stop: Arc<AtomicBool>,
}

impl StrictComfyServer {
    fn start(frames: u32, ready: bool) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert_ne!(port, 18191, "tests must never bind real :18191");
        l.set_nonblocking(true).unwrap();

        let d = ws("srv_mp4");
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
                "r7".to_string(),
            ),
        )
        .unwrap();
        let st = Arc::new(Mutex::new(ServerState {
            ready,
            mp4: fs::read(&p).unwrap(),
            ..Default::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let st2 = Arc::clone(&st);
        let stop2 = Arc::clone(&stop);

        thread::spawn(move || {
            while !stop2.load(Ordering::SeqCst) {
                match l.accept() {
                    Ok((c, _)) => {
                        let st = Arc::clone(&st2);
                        thread::spawn(move || serve_one(c, st));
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

impl Drop for StrictComfyServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn send_http(s: &mut TcpStream, code: u16, ct: &str, b: &[u8]) {
    let hdr = format!(
        "HTTP/1.1 {code} OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        b.len()
    );
    let _ = s.write_all(hdr.as_bytes());
    let _ = s.write_all(b);
}

fn serve_one(mut c: TcpStream, st: Arc<Mutex<ServerState>>) {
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
    while b.len() < he + cl {
        match c.read(&mut t) {
            Ok(0) => break,
            Ok(n) => b.extend_from_slice(&t[..n]),
            Err(_) => return,
        }
    }
    let body = &b[he..(he + cl).min(b.len())];
    let line = h.lines().next().unwrap_or("").to_string();
    let mut g = st.lock().unwrap();
    g.log.push(line.clone());

    if line.starts_with("POST /upload/image") {
        if g.fail_upload {
            send_http(&mut c, 500, "application/json", br#"{"error":"upload_failed"}"#);
            return;
        }
        let s_body = String::from_utf8_lossy(body);
        let fname = s_body
            .split("filename=\"")
            .nth(1)
            .and_then(|r| r.split('"').next())
            .unwrap_or("up.bin")
            .to_string();
        g.uploads.push(fname.clone());
        let resp = json!({ "name": fname, "subfolder": "", "type": "input" }).to_string();
        send_http(&mut c, 200, "application/json", resp.as_bytes());
    } else if line.starts_with("POST /prompt") {
        let v: Value = serde_json::from_slice(body).unwrap_or(json!({}));
        if let Some(nodes) = v.get("prompt").and_then(Value::as_object) {
            for node in nodes.values() {
                let ct = node.get("class_type").and_then(Value::as_str).unwrap_or("");
                if !STANDARD_COMFYUI_NODES.contains(&ct) {
                    let m = json!({
                        "error": { "type": "missing_node_type", "message": format!("Node '{ct}' not found") }
                    })
                    .to_string();
                    send_http(&mut c, 400, "application/json", m.as_bytes());
                    return;
                }
            }
        }
        let client_id = v["prompt_id"].as_str().unwrap_or("p").to_string();
        let rid = g.own_id.clone().unwrap_or(client_id);
        g.posts.push((rid.clone(), v));
        if g.put_new_job_pending {
            g.pending.push(rid.clone());
        } else if !g.ready {
            g.running.push(rid.clone());
        }
        g.history.insert(
            rid.clone(),
            json!({
                "status": { "status_str": "success", "completed": true, "messages": [["execution_start", {"prompt_id": rid, "timestamp": 1_735_400_000_000u64}], ["execution_success", {"prompt_id": rid, "timestamp": 1_735_400_010_500u64}]] },
                "outputs": { "9": { "videos": [{ "filename": "o.mp4", "subfolder": "", "type": "output" }] } }
            }),
        );
        let resp = json!({ "prompt_id": rid, "number": 1, "node_errors": {} }).to_string();
        send_http(&mut c, 200, "application/json", resp.as_bytes());
    } else if line.starts_with("GET /queue") {
        let running: Vec<Value> = g.running.iter().enumerate().map(|(i, id)| json!([i, id])).collect();
        let pending: Vec<Value> = g.pending.iter().enumerate().map(|(i, id)| json!([i, id])).collect();
        let resp = json!({ "queue_running": running, "queue_pending": pending }).to_string();
        send_http(&mut c, 200, "application/json", resp.as_bytes());
    } else if line.starts_with("POST /queue") {
        let v: Value = serde_json::from_slice(body).unwrap_or(json!({}));
        if let Some(arr) = v.get("delete").and_then(Value::as_array) {
            for id in arr.iter().filter_map(Value::as_str) {
                g.deleted.push(id.to_string());
                g.pending.retain(|p| p != id);
            }
        }
        send_http(&mut c, 200, "application/json", b"{}");
    } else if line.starts_with("POST /interrupt") {
        g.interrupt_count += 1;
        g.running.clear();
        send_http(&mut c, 200, "application/json", b"{}");
    } else if line.starts_with("GET /history/") {
        let id = line.split_whitespace().nth(1).unwrap_or("")["/history/".len()..].to_string();
        let r = if g.ready {
            g.history
                .get(&id)
                .map(|entry| json!({ id: entry }))
                .unwrap_or_else(|| json!({}))
        } else {
            json!({})
        };
        send_http(&mut c, 200, "application/json", r.to_string().as_bytes());
    } else if line.starts_with("GET /view") {
        let m = g.mp4.clone();
        send_http(&mut c, 200, "video/mp4", &m);
    } else {
        send_http(&mut c, 200, "application/json", b"{}");
    }
}

fn ws(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(1);
    let d = std::env::temp_dir().join(format!(
        "vcue_r7_reg_{tag}_{}_{}",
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

fn make_req(s: &StrictComfyServer, shot: &str, wait_ms: u64) -> SingleLiveGpuJobRequest {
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

#[test]
fn e1_edit_during_render_survives_intact() {
    let d = proj("e1");
    let missing = d.join("no_policy.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

    let s = StrictComfyServer::start(SAMPLE_SHOT1_FRAMES, false);
    let r = make_req(&s, SAMPLE_SHOT1_ID, 20_000);
    let d2 = d.clone();
    let h = thread::spawn(move || run_job(&d2, &r));
    s.wait_post(1);

    // Concurrent user edit while HTTP render is in progress
    let (mut p, mut hi) = load_v4_workspace(&d).unwrap();
    let shot2_sel = p.shot(SAMPLE_SHOT2_ID).unwrap().selected_take_id.clone();
    assert!(shot2_sel.is_some());
    let snap = p.clone();
    p.shot_mut(SAMPLE_SHOT2_ID).unwrap().approved_take_id = shot2_sel.clone();
    p.lines[0].text = "edited dialogue during render".into();
    hi.push_undo("user edit during render", snap);
    save_v4_workspace_pair(&d, &p, &hi).unwrap();

    // Now allow render to finish
    s.st.lock().unwrap().ready = true;
    let rep = h.join().unwrap().expect("render must succeed");
    assert!(rep.take_id.contains("live"));
    assert!(rep.approved_take_id_unchanged);

    // Concurrent edits MUST survive 100% intact!
    let (p_after, hi_after) = load_v4_workspace(&d).unwrap();
    assert_eq!(
        p_after.shot(SAMPLE_SHOT2_ID).unwrap().approved_take_id,
        shot2_sel,
        "concurrent shot2 approval must survive render commit"
    );
    assert_eq!(
        p_after.lines[0].text, "edited dialogue during render",
        "concurrent dialogue edit must survive render commit"
    );
    assert_eq!(hi_after.undo_stack.len(), 1, "only user undo entry survives");
    assert_eq!(hi_after.undo_stack[0].label, "user edit during render");
    assert!(p_after.take(&rep.take_id).is_some());
}

#[test]
fn e2_concurrent_clicks_strictly_one_post_prompt() {
    let d = proj("e2");
    let missing = d.join("no_policy.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

    let s = StrictComfyServer::start(SAMPLE_SHOT1_FRAMES, false);
    let handles: Vec<_> = [SAMPLE_SHOT1_ID, SAMPLE_SHOT1_ID, SAMPLE_SHOT2_ID]
        .iter()
        .map(|shot| {
            let r = make_req(&s, shot, 10_000);
            let d_c = d.clone();
            thread::spawn(move || run_job(&d_c, &r))
        })
        .collect();

    s.wait_post(1);
    thread::sleep(Duration::from_millis(120));
    assert_eq!(
        s.posts().len(),
        1,
        "3 concurrent clicks must submit AT MOST 1 POST /prompt"
    );

    s.st.lock().unwrap().ready = true;
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let ok_count = results.iter().filter(|r| r.is_ok()).count();
    let refused_count = results
        .iter()
        .filter(|r| matches!(r, Err(m) if m.contains("already running")))
        .count();
    assert_eq!(ok_count, 1, "exactly 1 concurrent click should succeed");
    assert_eq!(refused_count, 2, "2 concurrent clicks must be immediately refused");
    assert_eq!(s.posts().len(), 1);

    let (p, _) = load_v4_workspace(&d).unwrap();
    let live_takes: Vec<_> = p.takes.iter().filter(|t| t.id.contains("live")).collect();
    assert_eq!(live_takes.len(), 1);
}

#[test]
fn e3_timeout_then_reclick_resumes_existing_prompt_without_duplicate_post() {
    let d = proj("e3");
    let missing = d.join("no_policy.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

    let s = StrictComfyServer::start(SAMPLE_SHOT1_FRAMES, false);

    // 1st click times out while server still runs job -> work/live_gpu_active.json preserved
    let err1 = run_job(&d, &make_req(&s, SAMPLE_SHOT1_ID, 150)).unwrap_err();
    assert!(err1.contains("timeout"));
    assert_eq!(s.posts().len(), 1);
    let active = inspect_active_live_gpu_job(&d).unwrap().expect("active job preserved");
    assert_eq!(active.shot_id, SAMPLE_SHOT1_ID);

    // Clicking a DIFFERENT shot while job is still running on server MUST be refused
    let err_other = run_job(&d, &make_req(&s, SAMPLE_SHOT2_ID, 150)).unwrap_err();
    assert!(err_other.contains("already running"));
    assert_eq!(s.posts().len(), 1);

    // 2nd click on SAME shot resumes polling existing prompt_id (NO duplicate POST /prompt!)
    let err2 = run_job(&d, &make_req(&s, SAMPLE_SHOT1_ID, 150)).unwrap_err();
    assert!(err2.contains("timeout"));
    assert_eq!(s.posts().len(), 1, "timeout re-click MUST NOT submit duplicate POST /prompt");

    // Server finishes -> 3rd click resumes and collects result cleanly, clearing active file
    s.st.lock().unwrap().ready = true;
    let rep = run_job(&d, &make_req(&s, SAMPLE_SHOT1_ID, 3000)).expect("resumed poll succeeds");
    assert!(rep.resumed_existing_job);
    assert_eq!(rep.prompt_id, active.prompt_id);
    assert_eq!(s.posts().len(), 1, "still only 1 POST /prompt across all retries/resumes");
    assert!(inspect_active_live_gpu_job(&d).unwrap().is_none());
}

#[test]
fn e4_cancel_is_targeted_and_never_interrupts_foreign_running_job() {
    let missing = ws("e4_pol").join("no_policy.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

    // Case A: Our job is in queue_running -> cancel calls POST /interrupt and cleans active file
    {
        let d = proj("e4_running");
        let s = StrictComfyServer::start(SAMPLE_SHOT1_FRAMES, false);
        let cancel = Arc::new(AtomicBool::new(false));
        let r = make_req(&s, SAMPLE_SHOT1_ID, 10_000);
        let (c2, d2) = (Arc::clone(&cancel), d.clone());
        let h = thread::spawn(move || submit_single_live_gpu_job(&d2, &r, c2));
        s.wait_post(1);
        cancel.store(true, Ordering::SeqCst);
        let err = h.join().unwrap().unwrap_err();
        assert!(err.contains("cancelled"));
        assert_eq!(s.st.lock().unwrap().interrupt_count, 1);
        assert!(inspect_active_live_gpu_job(&d).unwrap().is_none());
    }

    // Case B: Foreign job is in queue_running, OUR job is in queue_pending ->
    // cancel calls POST /queue delete and NEVER calls POST /interrupt!
    {
        let d = proj("e4_pending");
        let s = StrictComfyServer::start(SAMPLE_SHOT1_FRAMES, false);
        {
            let mut g = s.st.lock().unwrap();
            g.running.push("foreign-job-999".to_string());
            g.put_new_job_pending = true;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let r = make_req(&s, SAMPLE_SHOT1_ID, 10_000);
        let (c2, d2) = (Arc::clone(&cancel), d.clone());
        let h = thread::spawn(move || submit_single_live_gpu_job(&d2, &r, c2));
        s.wait_post(1);
        let our_id = s.posts()[0].clone();
        cancel.store(true, Ordering::SeqCst);
        let err = h.join().unwrap().unwrap_err();
        assert!(err.contains("cancelled"));
        let g = s.st.lock().unwrap();
        assert_eq!(g.deleted, vec![our_id]);
        assert_eq!(g.interrupt_count, 0, "must NEVER call /interrupt when foreign job is running");
        assert!(inspect_active_live_gpu_job(&d).unwrap().is_none());
    }
}

#[test]
fn e5_server_assigned_prompt_id_is_tracked_end_to_end() {
    let d = proj("e5");
    let missing = d.join("no_policy.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

    let s = StrictComfyServer::start(SAMPLE_SHOT1_FRAMES, true);
    s.st.lock().unwrap().own_id = Some("server-made-id".to_string());

    let rep = run_job(&d, &make_req(&s, SAMPLE_SHOT1_ID, 5000))
        .expect("must adopt server-assigned prompt_id");
    assert_eq!(rep.prompt_id, "server-made-id");
    assert_eq!(s.posts().len(), 1);
    assert!(
        s.st.lock()
            .unwrap()
            .log
            .iter()
            .any(|l| l.starts_with("GET /history/server-made-id")),
        "must poll /history/<server_id>"
    );
}

#[test]
fn e6_real_comfyui_nodes_upload_image_and_template_substitution() {
    let d = proj("e6");
    let missing = d.join("no_policy.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

    let s = StrictComfyServer::start(SAMPLE_SHOT1_FRAMES, true);

    // 1. Standard shot render passes strict ComfyUI node allow-list (no VcueInputBindings/VcueSaveOutput)
    let rep1 = run_job(&d, &make_req(&s, SAMPLE_SHOT1_ID, 5000)).expect("standard graph passes");
    assert!(rep1.take_id.contains("live"));
    let first_payload = s.st.lock().unwrap().posts[0].1["prompt"].clone();
    for node in first_payload.as_object().unwrap().values() {
        let ct = node["class_type"].as_str().unwrap();
        assert!(STANDARD_COMFYUI_NODES.contains(&ct), "unexpected custom node {ct}");
    }

    // 2. MP4 guided render uploads BOTH MP4 AND extracted frame-0 PNG via POST /upload/image;
    //    unwired fallback LoadImage MUST report guidance_used=None (P1-2)!
    let mut r_guided = make_req(&s, SAMPLE_SHOT1_ID, 5000);
    r_guided.mode = LiveGpuRenderMode::GuidedI2vOrV2v {
        guidance_path: PathBuf::from("media/shot2_base.mp4"),
    };
    let rep2 = run_job(&d, &r_guided).expect("guided MP4 upload + render passes");
    assert!(rep2.guidance_used.is_none(), "unwired fallback LoadImage must report guidance_used=None");
    assert!(rep2.uploaded_files.iter().any(|f| f.ends_with(".mp4")));
    assert!(rep2.uploaded_files.iter().any(|f| f.ends_with(".png")));
    let second_payload = s.st.lock().unwrap().posts[1].1["prompt"].clone();
    assert_eq!(second_payload["5"]["class_type"], "LoadImage");

    // 3. When /upload/image fails, submit fails BEFORE POST /prompt and does not mutate state
    let posts_before = s.posts().len();
    s.st.lock().unwrap().fail_upload = true;
    assert!(run_job(&d, &r_guided).is_err());
    assert_eq!(s.posts().len(), posts_before);
    s.st.lock().unwrap().fail_upload = false;

    // 4. Optional external workflow template JSON placeholder substitution (with wired LoadImage!)
    let tpl_path = d.join("vcue_workflow_template.json");
    let tpl = json!({
        "1": { "class_type": "CheckpointLoaderSimple", "inputs": { "ckpt_name": "{{model}}" } },
        "2": { "class_type": "CLIPTextEncode", "inputs": { "text": "{{prompt}}", "clip": ["1", 1] } },
        "3": { "class_type": "CLIPTextEncode", "inputs": { "text": "{{negative_prompt}}", "clip": ["1", 1] } },
        "4": { "class_type": "EmptyLatentImage", "inputs": { "width": "{{width}}", "height": "{{height}}", "batch_size": "{{frames}}" } },
        "5": { "class_type": "LoadImage", "inputs": { "image": "{{guidance_image}}" } },
        "6": { "class_type": "KSampler", "inputs": { "seed": "{{seed}}", "steps": "{{steps}}", "guide_image": ["5", 0] } },
        "8": { "class_type": "CreateVideo", "inputs": { "images": ["7", 0], "fps": "{{fps}}" } },
        "9": { "class_type": "SaveVideo", "inputs": { "video": ["8", 0], "filename_prefix": "{{filename_prefix}}" } }
    });
    fs::write(&tpl_path, serde_json::to_string_pretty(&tpl).unwrap()).unwrap();
    let rep3 = run_job(&d, &r_guided).expect("template workflow passes");
    assert!(rep3.take_id.contains("live"));
    assert!(rep3.guidance_used.is_some(), "wired LoadImage in template must report guidance_used=Some");
    let tpl_posted = s.st.lock().unwrap().posts.last().unwrap().1["prompt"].clone();
    assert_eq!(tpl_posted["4"]["inputs"]["batch_size"], SAMPLE_SHOT1_FRAMES);
    assert_eq!(tpl_posted["8"]["inputs"]["fps"], 24);
    assert!(tpl_posted["5"]["inputs"]["image"].as_str().unwrap().ends_with(".png"));
}

#[test]
fn e7_short_take_frame_mismatch_keeps_selected_and_final_export_working() {
    let d = proj("e7");
    let missing = d.join("no_policy.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

    let (p_before, _) = load_v4_workspace(&d).unwrap();
    let orig_sel = p_before.shot(SAMPLE_SHOT1_ID).unwrap().selected_take_id.clone();
    let orig_appr = p_before.shot(SAMPLE_SHOT1_ID).unwrap().approved_take_id.clone();

    let s = StrictComfyServer::start(17, true);
    let rep = run_job(&d, &make_req(&s, SAMPLE_SHOT1_ID, 5000)).expect("short take still registered");
    assert_eq!(rep.frame_count, 17);
    assert_eq!(rep.expected_frame_count, SAMPLE_SHOT1_FRAMES);
    assert!(rep.frame_count_mismatch);
    assert!(!rep.selected_take_updated);
    assert!(rep.warning.is_some());

    let (p_after, _) = load_v4_workspace(&d).unwrap();
    assert!(p_after.take(&rep.take_id).is_some(), "immutable candidate must be registered");
    assert_eq!(
        p_after.shot(SAMPLE_SHOT1_ID).unwrap().selected_take_id,
        orig_sel,
        "mismatched frame count must NOT overwrite selected_take_id"
    );
    assert_eq!(
        p_after.shot(SAMPLE_SHOT1_ID).unwrap().approved_take_id,
        orig_appr,
        "approved_take_id must NEVER be changed"
    );

    // FinalMaster export MUST still succeed!
    let export_out = d.join("exports/final.mp4");
    let exp = export_v4_chapter(&d, &p_after, &export_out).expect("FinalMaster export must succeed");
    assert!(exp.output_mp4.is_file());
}

#[test]
fn e8_gen08_symlinks_audio_inputs_workspace_and_fail_closed_reserved_gpu() {
    let base = ws("e8");
    let missing = base.join("missing_policy.json");
    let s = StrictComfyServer::start(SAMPLE_SHOT1_FRAMES, true);

    {
        let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

        // 1. Direct & symlink guidance into gen_08 refused
        let g = base.join("gen_08");
        fs::create_dir_all(&g).unwrap();
        let d = proj("e8_guide");
        fs::copy(d.join("media/shot2_base.mp4"), g.join("a.mp4")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(g.join("a.mp4"), d.join("media/guide.mp4")).unwrap();

        let mut r = make_req(&s, SAMPLE_SHOT1_ID, 3000);
        r.mode = LiveGpuRenderMode::GuidedI2vOrV2v {
            guidance_path: g.join("a.mp4"),
        };
        assert!(run_job(&d, &r).is_err(), "direct gen_08 guidance must be refused");

        #[cfg(unix)]
        {
            r.mode = LiveGpuRenderMode::GuidedI2vOrV2v {
                guidance_path: PathBuf::from("media/guide.mp4"),
            };
            assert!(run_job(&d, &r).is_err(), "symlink gen_08 guidance must be refused");
        }

        // 2. Shot line audio input in gen_08/ refused (ZERO posts)
        let d_audio = proj("e8_audio");
        let (mut p, h) = load_v4_workspace(&d_audio).unwrap();
        fs::create_dir_all(d_audio.join("gen_08")).unwrap();
        fs::copy(d_audio.join("audio/line_god_01.wav"), d_audio.join("gen_08/v.wav")).unwrap();
        p.lines[0].audio = Some(FileRef {
            path: "gen_08/v.wav".into(),
            sha256: sha256_file(&d_audio.join("gen_08/v.wav")).unwrap(),
        });
        save_v4_workspace_pair(&d_audio, &p, &h).unwrap();
        assert!(
            run_job(&d_audio, &make_req(&s, SAMPLE_SHOT1_ID, 3000)).is_err(),
            "line audio in gen_08 must be refused"
        );

        // 3. Workspace symlink into gen_08ws refused
        #[cfg(unix)]
        {
            let real = base.join("gen_08ws");
            fs::create_dir_all(&real).unwrap();
            create_gen09_sample_project(&real).unwrap();
            fs::copy(d.join(MODELS_V1_FILENAME), real.join(MODELS_V1_FILENAME)).unwrap();
            let alias = base.join("alias");
            std::os::unix::fs::symlink(&real, &alias).unwrap();
            assert!(
                run_job(&alias, &make_req(&s, SAMPLE_SHOT1_ID, 3000)).is_err(),
                "workspace symlink into gen_08 must be refused"
            );
        }

        // 4. Reserved GPU blocked case-insensitively
        for (node, idx) in [("reserved-llm", 7u32), ("reserved-node", 7), ("RESERVED-NODE", 7)] {
            assert!(
                validate_no_reserved_gpu(node, idx, &format!("{node}:gpu{idx}"), GpuRole::General)
                    .is_err(),
                "{node}:{idx} must be refused"
            );
            let mut r_bad = make_req(&s, SAMPLE_SHOT1_ID, 3000);
            r_bad.target_node_id = node.into();
            r_bad.target_gpu_index = idx;
            assert!(run_job(&d, &r_bad).is_err());
        }
        assert_eq!(s.posts().len(), 0, "NO forbidden request may ever reach POST /prompt");
    }

    // 5. Fail-closed when NO reserved GPU policy is configured at all!
    {
        let _env = PolicyEnvGuard::set(None, Some(&missing));
        let d = proj("e8_fail_closed");
        let err = run_job(&d, &make_req(&s, SAMPLE_SHOT1_ID, 3000)).unwrap_err();
        assert!(err.contains("fail-closed"));
        assert_eq!(s.posts().len(), 0);
    }
}

#[test]
fn e9_production_strict_endpoint_and_single_use_bound_ticket() {
    let s = StrictComfyServer::start(SAMPLE_SHOT1_FRAMES, true);
    let d = proj("e9");
    let missing = d.join("no_policy.json");
    let _env = PolicyEnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));

    // Production strict validator refuses unconfigured policy and permanently blocks :18191
    assert!(validate_approved_live_endpoint_strict(&s.url(), &s.url()).is_err());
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

    let ep = ResolvedEndpoint {
        node_id: "local_a6000".into(),
        gpu_index: 0,
        gpu_key: "local_a6000:gpu0".into(),
        role: GpuRole::General,
        url: s.url(),
        via: "direct".into(),
    };
    let mut t = LiveGpuOptInTicket::for_shot(
        "ch_gen09",
        "Genesis Ch09",
        "only_shot_A",
        ModelStage::VideoShot,
        QualityTier::Draft,
    );
    t.approved_endpoint = s.url();
    t.allow_live_gpu = true;
    t.explicit_user_confirmed = true;
    let m = JobManager::new(&d, ep)
        .unwrap()
        .with_allow_live_gpu(true)
        .with_single_live_gpu_ticket(t);

    let wf = json!({
        "1": { "class_type": "CheckpointLoaderSimple", "inputs": { "ckpt_name": "base" } },
        "2": { "class_type": "CLIPTextEncode", "inputs": { "text": "ok", "clip": ["1", 1] } },
        "8": { "class_type": "SaveImage", "inputs": { "images": ["2", 0], "filename_prefix": "x" } }
    });

    for seg in ["shot_B", "shot_C", "shot_D"] {
        let mut j = JobRequest::new(
            JobWant {
                kind: "video".into(),
                segment_id: seg.into(),
                size: [480, 272],
                frames: 24,
                mode: "draft".into(),
                seed: 1,
            },
            wf.clone(),
        );
        j.max_tries = 1;
        assert!(m.submit_all(&[j]).is_err(), "ticket for only_shot_A must refuse {seg}");
    }
    assert_eq!(s.posts().len(), 0);

    // Submitting bound shot succeeds ONCE, then second attempt is refused!
    let mut ok_job = JobRequest::new(
        JobWant {
            kind: "video".into(),
            segment_id: "only_shot_A".into(),
            size: [480, 272],
            frames: 24,
            mode: "draft".into(),
            seed: 1,
        },
        wf,
    );
    ok_job.max_tries = 1;
    assert_eq!(m.submit_all(&[ok_job.clone()]).unwrap().submitted, 1);
    assert!(m.submit_all(&[ok_job]).is_err(), "consumed ticket must never submit twice");
    assert_eq!(s.posts().len(), 1);
}
