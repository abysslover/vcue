//! Tests for 3b (Policy-Gated Local GPU `:18191` & Two-Machine `gpu1` + `local` Queue).
//!
//! NEVER binds or connects to real `http://127.0.0.1:18191`! All `:18191` open/refuse checks
//! execute via pure validation and `--dry-run` (0 sockets), and all live queue/failover tests
//! bind ephemeral `127.0.0.1:0` fake ComfyUI servers (`assert_ne!(port, 18191)`).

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
    static BASE: OnceLock<PathBuf> = OnceLock::new();
    static N: AtomicUsize = AtomicUsize::new(1);
    let base = {
        let _g = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        BASE.get_or_init(std::env::temp_dir).clone()
    };
    let d = base.join(format!(
        "vcue_3b_{tag}_{}_{}",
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

fn invoke_cli(args: &[&str]) -> CommandOutcome {
    let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
    vcue_core::commands::run_cli_outcome(&owned)
}

fn write_cluster(ws: &Path, local_allow: bool, gpu1_allow: bool) {
    let c = json!({
        "schema": SCHEMA_CLUSTER,
        "default_node": "gpu1",
        "nodes": [
            {
                "id": "local_a6000", "host": "127.0.0.1", "via": "direct",
                "allow": local_allow,
                "gpus": [{"index": 0, "name": "RTX A6000", "vram_gb": 48, "role": "general", "allow": local_allow, "port": 18191}]
            },
            {
                "id": "gpu1", "host": "127.0.0.1", "via": "ssh_tunnel",
                "allow": gpu1_allow,
                "gpus": [{"index": 0, "name": "H100", "vram_gb": 80, "role": "general", "allow": gpu1_allow, "port": 28194}]
            }
        ],
        "never_gpus": ["reserved-llm:gpu7"]
    });
    fs::write(ws.join("vcue_cluster.json"), c.to_string()).unwrap();
}

#[test]
fn local_18191_policy_gate_opens_only_when_configured_and_all_other_guards_hold() {
    let ws = temp_ws("policy_18191");
    create_gen09_sample_project(&ws).unwrap();
    let (mut proj, hist) = v4_workflow::load_v4_workspace(&ws).unwrap();
    proj.shot_mut(SAMPLE_SHOT1_ID).unwrap().duration_frames = 73;
    v4_workflow::save_v4_workspace_pair(&ws, &proj, &hist).unwrap();

    let mut cat = ModelCatalog::default_pre_gpu();
    cat.allow_live_gpu = true;
    cat.save_atomic(ws.join(MODELS_V1_FILENAME)).unwrap();
    write_cluster(&ws, true, true);

    fs::create_dir_all(ws.join("pose")).unwrap();
    let src = ws.join("pose/src.png");
    fs::write(&src, minimal_png([1, 2, 3])).unwrap();
    let jpath = ws.join("j.json");
    fs::write(
        &jpath,
        json!([{"out": "o/1.png", "make": "still", "args": {"prompt": "one", "images": [src.display().to_string()], "seed": 1}}]).to_string(),
    )
    .unwrap();

    let tmp = ws.join("tmp");
    let pol = ws.join("gpu_policy.json");
    let (ws_s, j_s) = (ws.display().to_string(), jpath.display().to_string());
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&pol), Some(&tmp));

    // 1. Missing policy file -> refused
    assert!(validate_approved_live_endpoint("http://127.0.0.1:18191", "http://127.0.0.1:18191").is_err());
    assert!(validate_approved_live_endpoint_strict("http://127.0.0.1:18191", "http://127.0.0.1:18191").is_err());
    let dry = invoke_cli(&["live-gpu-shot", "--root", &ws_s, "--shot", SAMPLE_SHOT1_ID, "--first", "pose/src.png", "--steps", "4", "--node", "local_a6000", "--endpoint", "http://127.0.0.1:18191", "--dry-run"]);
    assert!(!dry.ok, "missing policy must refuse :18191");

    // 2. Policy with :18191 in approved_endpoint (NOT approved_local_endpoint) -> refused!
    fs::write(&pol, r#"{"reserved_gpus":["reserved-node:gpu7"],"approved_endpoint":"http://127.0.0.1:18191","max_batch_jobs":10}"#).unwrap();
    assert!(validate_approved_live_endpoint("http://127.0.0.1:18191", "http://127.0.0.1:18191").is_err());
    assert!(validate_approved_live_endpoint_strict("http://127.0.0.1:18191", "http://127.0.0.1:18191").is_err());

    // 3. Corrupt policy file -> refused!
    fs::write(&pol, "{broken").unwrap();
    assert!(validate_approved_live_endpoint("http://127.0.0.1:18191", "http://127.0.0.1:18191").is_err());

    // 4. Policy with exact approved_local_endpoint="http://127.0.0.1:18191" -> opens exact URL only!
    fs::write(
        &pol,
        r#"{"reserved_gpus":["reserved-node:gpu7"],"approved_endpoint":"http://127.0.0.1:28194","approved_local_endpoint":"http://127.0.0.1:18191","max_batch_jobs":10}"#,
    )
    .unwrap();
    {
        // Exact http://127.0.0.1:18191 succeeds in strict + dev validators & node-aware resolver (0 sockets!)
        assert_eq!(validate_approved_live_endpoint_strict("http://127.0.0.1:18191", "http://127.0.0.1:18191").unwrap().port, 18191);
        assert_eq!(validate_approved_live_endpoint("http://127.0.0.1:18191", "http://127.0.0.1:18191").unwrap().port, 18191);
        assert_eq!(resolve_live_gpu_endpoint_for_node("local_a6000", "", "").unwrap(), "http://127.0.0.1:18191");

        // All three CLI commands succeed on --dry-run (0 sockets!) with --node local_a6000
        let s_dry = invoke_cli(&["live-gpu-shot", "--root", &ws_s, "--shot", SAMPLE_SHOT1_ID, "--first", "pose/src.png", "--steps", "4", "--node", "local_a6000", "--dry-run"]);
        assert!(s_dry.ok, "shot dry-run on local_a6000 failed: {}", s_dry.human_text);
        assert_eq!(s_dry.data["endpoint"], "http://127.0.0.1:18191");

        let st_dry = invoke_cli(&["live-gpu-still", "--root", &ws_s, "--shot", SAMPLE_SHOT1_ID, "--image", "pose/src.png", "--change", "brighter", "--node", "local_a6000", "--dry-run"]);
        assert!(st_dry.ok, "still dry-run on local_a6000 failed: {}", st_dry.human_text);

        let b_dry = invoke_cli(&["render-batch-queue", "--root", &ws_s, "--jobs", &j_s, "--machine", "local", "--dry-run"]);
        assert!(b_dry.ok, "batch dry-run on local failed: {}", b_dry.human_text);
        assert_eq!(b_dry.data["report"]["endpoint"], "http://127.0.0.1:18191");

        let both_dry = invoke_cli(&["render-batch-queue", "--root", &ws_s, "--jobs", &j_s, "--machine", "both", "--dry-run"]);
        assert!(both_dry.ok, "batch dry-run both failed: {}", both_dry.human_text);

        // Aliases remain strictly refused even when approved_local_endpoint is configured!
        for alias in [
            "http://localhost:18191",
            "http://0.0.0.0:18191",
            "http://[::1]:18191",
            "http://127.0.0.2:18191",
            "http://127.0.0.1:18191/",
        ] {
            assert!(validate_approved_live_endpoint(alias, alias).is_err(), "alias {alias} must fail");
            assert!(validate_approved_live_endpoint_strict(alias, alias).is_err(), "strict alias {alias} must fail");
        }

        // Reserved GPU is NEVER opened by approved_local_endpoint!
        let r_res = invoke_cli(&["live-gpu-shot", "--root", &ws_s, "--shot", SAMPLE_SHOT1_ID, "--first", "pose/src.png", "--steps", "4", "--node", "reserved-llm", "--gpu", "7", "--endpoint", "http://127.0.0.1:18191", "--dry-run"]);
        assert!(!r_res.ok, "reserved-llm:gpu7 must stay blocked");

        // vcue_cluster.json allow=false STILL blocks local_a6000!
        write_cluster(&ws, false, true);
        let r_dis = invoke_cli(&["live-gpu-shot", "--root", &ws_s, "--shot", SAMPLE_SHOT1_ID, "--first", "pose/src.png", "--steps", "4", "--node", "local_a6000", "--dry-run"]);
        assert!(!r_dis.ok, "vcue_cluster.json allow=false must still block local_a6000");
        write_cluster(&ws, true, true);

        // allow_live_gpu=false STILL blocks local_a6000!
        cat.allow_live_gpu = false;
        cat.save_atomic(ws.join(MODELS_V1_FILENAME)).unwrap();
        let r_cat = invoke_cli(&["live-gpu-shot", "--root", &ws_s, "--shot", SAMPLE_SHOT1_ID, "--first", "pose/src.png", "--steps", "4", "--node", "local_a6000", "--dry-run"]);
        assert!(!r_cat.ok, "allow_live_gpu=false must still block local_a6000");
    }
}

struct FakeMultiState {
    delay: Duration,
    png: Vec<u8>,
    fail_all_posts: bool,
    submitted_seeds: Vec<u64>,
    jobs: BTreeMap<String, Instant>,
}

struct FakeMultiServer {
    port: u16,
    st: Arc<Mutex<FakeMultiState>>,
    stop: Arc<AtomicBool>,
}

impl FakeMultiServer {
    fn start(delay: Duration, png: Vec<u8>, fail_all_posts: bool) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert_ne!(port, 18191, "tests must NEVER bind real :18191");
        l.set_nonblocking(true).unwrap();
        let st = Arc::new(Mutex::new(FakeMultiState {
            delay,
            png,
            fail_all_posts,
            submitted_seeds: Vec::new(),
            jobs: BTreeMap::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (st2, stop2) = (Arc::clone(&st), Arc::clone(&stop));
        thread::spawn(move || {
            while !stop2.load(Ordering::SeqCst) {
                match l.accept() {
                    Ok((mut conn, _)) => {
                        let st = Arc::clone(&st2);
                        thread::spawn(move || handle_multi_conn(&mut conn, &st));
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

    fn seeds(&self) -> Vec<u64> {
        self.st.lock().unwrap().submitted_seeds.clone()
    }
}

impl Drop for FakeMultiServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn handle_multi_conn(conn: &mut TcpStream, st: &Arc<Mutex<FakeMultiState>>) {
    let _ = conn.set_read_timeout(Some(Duration::from_secs(3)));
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let he = loop {
        match conn.read(&mut tmp) {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break i + 4;
                }
            }
        }
    };
    let h = String::from_utf8_lossy(&buf[..he]).into_owned();
    let cl: usize = h
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case("content-length").then(|| v.trim().parse().ok()).flatten()
        })
        .unwrap_or(0);
    while buf.len() < he + cl {
        match conn.read(&mut tmp) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
        }
    }
    let body = &buf[he..(he + cl).min(buf.len())];
    let line = h.lines().next().unwrap_or("");
    let send = |s: &mut TcpStream, status: &str, ct: &str, b: &[u8]| {
        let _ = s.write_all(
            format!("HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len()).as_bytes(),
        );
        let _ = s.write_all(b);
    };

    if line.starts_with("POST /upload/image") {
        let s = String::from_utf8_lossy(body);
        let fname = s.split("filename=\"").nth(1).and_then(|x| x.split('"').next()).unwrap_or("img.png");
        send(conn, "200 OK", "application/json", json!({ "name": fname, "subfolder": "", "type": "input" }).to_string().as_bytes());
    } else if line.starts_with("POST /prompt") {
        let v: Value = serde_json::from_slice(body).unwrap_or(json!({}));
        let pid = v["prompt_id"].as_str().unwrap_or("pid").to_string();
        let seed = v["prompt"]["25"]["inputs"]["seed"].as_u64().unwrap_or(0);
        let mut g = st.lock().unwrap();
        if g.fail_all_posts {
            send(conn, "400 Bad Request", "application/json", br#"{"error":"local gpu down"}"#);
            return;
        }
        g.submitted_seeds.push(seed);
        let ready = Instant::now() + g.delay;
        g.jobs.insert(pid.clone(), ready);
        send(conn, "200 OK", "application/json", json!({ "prompt_id": pid }).to_string().as_bytes());
    } else if line.starts_with("GET /queue") {
        let now = Instant::now();
        let g = st.lock().unwrap();
        let running: Vec<Value> = g.jobs.iter().filter(|(_, t)| now < **t).map(|(id, _)| json!([0, id])).collect();
        send(conn, "200 OK", "application/json", json!({ "queue_running": running, "queue_pending": [] }).to_string().as_bytes());
    } else if line.starts_with("GET /history/") {
        let id = line.split_whitespace().nth(1).unwrap_or("").trim_start_matches("/history/");
        let g = st.lock().unwrap();
        let now = Instant::now();
        let resp = match g.jobs.get(id) {
            Some(t) if now >= *t => json!({ id: { "status": { "status_str": "success", "completed": true, "messages": [["execution_start", {"prompt_id": id, "timestamp": 1_735_400_000_000u64}], ["execution_success", {"prompt_id": id, "timestamp": 1_735_400_008_500u64}]] }, "outputs": { "27": { "images": [{ "filename": "mg_still.png", "subfolder": "", "type": "output" }] } } } }),
            _ => json!({}),
        };
        send(conn, "200 OK", "application/json", resp.to_string().as_bytes());
    } else if line.starts_with("GET /view") {
        let png = st.lock().unwrap().png.clone();
        send(conn, "200 OK", "image/png", &png);
    } else {
        send(conn, "200 OK", "application/json", br#"{"queue_running":[],"queue_pending":[]}"#);
    }
}

#[test]
fn two_machine_batch_queue_gpu1_and_local_locks_zero_dups_and_failover() {
    let png = minimal_png([20, 40, 60]);
    let srv_gpu1 = FakeMultiServer::start(Duration::from_millis(60), png.clone(), false);
    let srv_local = FakeMultiServer::start(Duration::from_millis(60), png.clone(), false);

    let ws = temp_ws("two_machines");
    create_gen09_sample_project(&ws).unwrap();
    let mut cat = ModelCatalog::default_pre_gpu();
    cat.allow_live_gpu = true;
    cat.save_atomic(ws.join(MODELS_V1_FILENAME)).unwrap();
    write_cluster(&ws, true, true);

    // Note: in test-loopback builds, omitting approved_endpoint allows both ephemeral fake servers!
    let pol = ws.join("gpu_policy.json");
    fs::write(&pol, r#"{"reserved_gpus":["reserved-node:gpu7"],"max_batch_jobs":30}"#).unwrap();
    let tmp = ws.join("tmp");
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&pol), Some(&tmp));

    fs::create_dir_all(ws.join("pose")).unwrap();
    let src = ws.join("pose/src.png");
    fs::write(&src, &png).unwrap();

    // 1. 12 jobs split across gpu1 + local (budget 20s -> ~2 stills per portion = 6 portions)
    let jobs: Vec<RenderBatchJob> = (1..=12u64)
        .map(|i| RenderBatchJob {
            out: format!("o/job_{i:02}.png"),
            make: "still".to_string(),
            args: json!({"prompt": format!("shot {i}"), "images": [src.display().to_string()], "seed": i}),
            shot_id: None,
            tier: None,
            select: true,
        })
        .collect();

    let mut cfg_local = RenderBatchQueueConfig::default().with_approved_endpoint(srv_local.url());
    cfg_local.machine_name = "local".to_string();
    cfg_local.target_node_id = "local_a6000".to_string();
    cfg_local.portion_budget_secs = 20.0;
    cfg_local.portion_release_pause_ms = 5;
    cfg_local.retry_delay_ms = 5;

    let mut cfg_gpu1 = RenderBatchQueueConfig::default().with_approved_endpoint(srv_gpu1.url());
    cfg_gpu1.machine_name = "gpu1".to_string();
    cfg_gpu1.target_node_id = "gpu1".to_string();
    cfg_gpu1.portion_budget_secs = 20.0;
    cfg_gpu1.portion_release_pause_ms = 5;
    cfg_gpu1.retry_delay_ms = 5;

    let rep = run_render_batch_queue_multi(
        &ws,
        &jobs,
        &[cfg_local.clone(), cfg_gpu1.clone()],
        Arc::new(AtomicBool::new(false)),
    )
    .expect("two-machine run");

    assert_eq!(rep.completed, 12);
    assert!(rep.failed.is_empty());
    assert!(rep.remaining.is_empty());
    assert!(tmp.join("g9/local.lock").is_file(), "local.lock must be created");
    assert!(tmp.join("g9/gpu1.lock").is_file(), "gpu1.lock must be created");

    let mut all_seeds = srv_gpu1.seeds();
    all_seeds.extend(srv_local.seeds());
    let uniq: BTreeSet<u64> = all_seeds.iter().copied().collect();
    assert_eq!(all_seeds.len(), 12, "strictly 12 submissions across both machines (0 duplicates)");
    assert_eq!(uniq.len(), 12, "every seed 1..=12 submitted exactly once");
    assert!(!srv_gpu1.seeds().is_empty() && !srv_local.seeds().is_empty(), "both machines must share work");

    // 2. Failover: local server fails every POST (hits 4 consecutive errors & stops),
    //    gpu1 MUST continue and finish ALL 8 jobs with 0 missing outputs!
    let srv_local_dead = FakeMultiServer::start(Duration::from_millis(10), png.clone(), true);
    let jobs2: Vec<RenderBatchJob> = (101..=108u64)
        .map(|i| RenderBatchJob {
            out: format!("o2/job_{i}.png"),
            make: "still".to_string(),
            args: json!({"prompt": format!("shot {i}"), "images": [src.display().to_string()], "seed": i}),
            shot_id: None,
            tier: None,
            select: true,
        })
        .collect();
    let mut cfg_local_dead = cfg_local.clone().with_approved_endpoint(srv_local_dead.url());
    cfg_local_dead.portion_budget_secs = 20.0;
    let rep2 = run_render_batch_queue_multi(
        &ws,
        &jobs2,
        &[cfg_local_dead, cfg_gpu1],
        Arc::new(AtomicBool::new(false)),
    )
    .expect("failover run");

    assert_eq!(rep2.completed, 8, "surviving gpu1 must complete all 8 jobs: {rep2:?}");
    assert!(rep2.failed.is_empty(), "no jobs should fail when gpu1 survives: {:?}", rep2.failed);
    assert!(rep2.remaining.is_empty());
    assert!(rep2.machines.iter().any(|m| m.machine == "local" && m.stopped_on_consecutive_errors));
    for i in 101..=108u64 {
        assert!(ws.join(format!("o2/job_{i}.png")).is_file());
    }
}
