use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::Duration;
use vcue_job::*;
use vcue_model::{ComputeClusterConfig, ComputeNode, GpuRole, GpuSlot, SCHEMA_CLUSTER};

static DIR_SEQ: AtomicU64 = AtomicU64::new(1);
static POLICY_ENV_LOCK: Mutex<()> = Mutex::new(());

struct PolicyEnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_reserved: Option<std::ffi::OsString>,
    prev_policy: Option<std::ffi::OsString>,
}

impl PolicyEnvGuard {
    fn set(reserved: Option<&str>, policy_path: Option<&std::path::Path>) -> Self {
        let lock = POLICY_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_reserved = std::env::var_os(vcue_model::ENV_VCUE_RESERVED_GPUS);
        let prev_policy = std::env::var_os(vcue_model::ENV_VCUE_GPU_POLICY_PATH);
        match reserved {
            Some(v) => std::env::set_var(vcue_model::ENV_VCUE_RESERVED_GPUS, v),
            None => std::env::remove_var(vcue_model::ENV_VCUE_RESERVED_GPUS),
        }
        match policy_path {
            Some(p) => std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, p),
            None => std::env::remove_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH),
        }
        Self {
            _lock: lock,
            prev_reserved,
            prev_policy,
        }
    }
}

impl Drop for PolicyEnvGuard {
    fn drop(&mut self) {
        match &self.prev_reserved {
            Some(v) => std::env::set_var(vcue_model::ENV_VCUE_RESERVED_GPUS, v),
            None => std::env::remove_var(vcue_model::ENV_VCUE_RESERVED_GPUS),
        }
        match &self.prev_policy {
            Some(v) => std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, v),
            None => std::env::remove_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH),
        }
    }
}

fn temp_dir(prefix: &str) -> PathBuf {
    let base = std::env::var("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let d = base.join(format!("vcue_job_{prefix}_{}_{}", std::process::id(), seq));
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn build_mp4(w: u32, h: u32, frames: u32, salt: u8) -> Vec<u8> {
    fn wrap(tag: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut b = Vec::with_capacity(8 + body.len());
        b.extend_from_slice(&((8 + body.len()) as u32).to_be_bytes());
        b.extend_from_slice(tag);
        b.extend_from_slice(body);
        b
    }
    let ftyp = wrap(b"ftyp", b"isom\x00\x00\x02\x00isommp41");
    let mut tkhd = vec![0u8; 84];
    tkhd[76..80].copy_from_slice(&(w << 16).to_be_bytes());
    tkhd[80..84].copy_from_slice(&(h << 16).to_be_bytes());
    let mut stsz = vec![0u8; 12];
    stsz[4..8].copy_from_slice(&1u32.to_be_bytes());
    stsz[8..12].copy_from_slice(&frames.to_be_bytes());
    let mdia = wrap(b"mdia", &wrap(b"minf", &wrap(b"stbl", &wrap(b"stsz", &stsz))));
    let mut trak = wrap(b"tkhd", &tkhd);
    trak.extend_from_slice(&mdia);
    let moov = wrap(b"moov", &wrap(b"trak", &trak));
    let mdat = wrap(b"mdat", &[1, 2, 3, salt]);
    let mut out = ftyp;
    out.extend_from_slice(&moov);
    out.extend_from_slice(&mdat);
    out
}

#[derive(Clone)]
enum MockAction {
    Complete(Vec<u8>),
    StayQueued,
    Fail(String),
}

#[derive(Default)]
struct MockState {
    queue: Vec<String>,
    history: BTreeMap<String, Value>,
    files: BTreeMap<String, Vec<u8>>,
    by_tag: BTreeMap<String, MockAction>,
    post_log: Vec<String>,
    delay_ms: u64,
}

struct MockComfy {
    addr: SocketAddr,
    state: Arc<Mutex<MockState>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockComfy {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1:0");
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let state = Arc::new(Mutex::new(MockState::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let st = Arc::clone(&state);
        let sp = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !sp.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let s = Arc::clone(&st);
                        thread::spawn(move || serve_one(stream, s));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            addr,
            state,
            stop,
            handle: Some(handle),
        }
    }

    fn restart(&self) {
        let mut s = self.state.lock().unwrap();
        s.queue.clear();
        s.history.clear();
    }

    fn finish_queued(&self, bytes: Vec<u8>) {
        let mut s = self.state.lock().unwrap();
        let queued: Vec<String> = s.queue.drain(..).collect();
        for pid in queued {
            let fname = format!("{pid}.mp4");
            s.files.insert(fname.clone(), bytes.clone());
            s.history.insert(
                pid.clone(),
                json!({
                    "status": {"status_str": "success", "completed": true, "messages": [
                        ["execution_start", {"prompt_id": pid, "timestamp": 1_735_400_000_000u64}],
                        ["execution_success", {"prompt_id": pid, "timestamp": 1_735_400_001_500u64}]
                    ]},
                    "outputs": {"1": {"videos": [{"filename": fname, "subfolder": "", "type": "output"}]}}
                }),
            );
        }
    }
}

impl Drop for MockComfy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn serve_one(mut stream: TcpStream, state: Arc<Mutex<MockState>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let (mut he, mut cl) = (None, 0usize);
    loop {
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if he.is_none() {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        he = Some(pos + 4);
                        for line in String::from_utf8_lossy(&buf[..pos]).lines() {
                            if let Some((k, v)) = line.split_once(':') {
                                if k.trim().eq_ignore_ascii_case("content-length") {
                                    cl = v.trim().parse().unwrap_or(0);
                                }
                            }
                        }
                    }
                }
                if let Some(end) = he {
                    if buf.len() >= end + cl {
                        break;
                    }
                }
            }
            Err(_) => break,
        }
    }
    let Some(end) = he else { return };
    let first = String::from_utf8_lossy(&buf[..end - 4])
        .lines()
        .next()
        .unwrap_or("")
        .to_string();
    let mut parts = first.split_whitespace();
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let body = &buf[end..buf.len().min(end + cl)];

    let (status, resp) = match (method, target) {
        ("GET", "/queue") => {
            let s = state.lock().unwrap();
            let pending: Vec<Value> = s.queue.iter().enumerate().map(|(i, p)| json!([i, p])).collect();
            (200, serde_json::to_vec(&json!({"queue_running": [], "queue_pending": pending})).unwrap())
        }
        ("GET", p) if p.starts_with("/history/") => {
            let pid = p.trim_start_matches("/history/");
            let s = state.lock().unwrap();
            let val = s.history.get(pid).map(|e| json!({ pid: e })).unwrap_or_else(|| json!({}));
            (200, serde_json::to_vec(&val).unwrap())
        }
        ("POST", "/prompt") => {
            let req: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
            let pid = req.get("prompt_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let tag = req.get("prompt").and_then(|p| p.get("tag")).and_then(|v| v.as_str()).unwrap_or("").to_string();
            let mut s = state.lock().unwrap();
            s.post_log.push(pid.clone());
            match s.by_tag.get(&tag).cloned().unwrap_or(MockAction::StayQueued) {
                MockAction::StayQueued => s.queue.push(pid.clone()),
                MockAction::Complete(bytes) => {
                    let fname = format!("{pid}.mp4");
                    s.files.insert(fname.clone(), bytes);
                    s.history.insert(
                        pid.clone(),
                        json!({
                            "status": {"status_str": "success", "completed": true, "messages": [
                                ["execution_start", {"prompt_id": pid, "timestamp": 1_735_400_000_000u64}],
                                ["execution_success", {"prompt_id": pid, "timestamp": 1_735_400_002_250u64}]
                            ]},
                            "outputs": {"1": {"videos": [{"filename": fname, "subfolder": "", "type": "output"}]}}
                        }),
                    );
                }
                MockAction::Fail(msg) => {
                    s.history.insert(
                        pid.clone(),
                        json!({
                            "status": {"status_str": "error", "completed": false,
                                "messages": [["execution_error", {"exception_message": msg}]]},
                            "outputs": {}
                        }),
                    );
                }
            }
            (200, serde_json::to_vec(&json!({"prompt_id": pid})).unwrap())
        }
        ("GET", p) if p.starts_with("/view?") => {
            let delay = state.lock().unwrap().delay_ms;
            if delay > 0 {
                thread::sleep(Duration::from_millis(delay));
            }
            let fname = p
                .trim_start_matches("/view?")
                .split('&')
                .find_map(|kv| kv.split_once('=').filter(|(k, _)| *k == "filename").map(|(_, v)| v))
                .unwrap_or("");
            let s = state.lock().unwrap();
            s.files
                .get(fname)
                .map(|b| (200, b.clone()))
                .unwrap_or_else(|| (404, b"missing".to_vec()))
        }
        _ => (404, b"not found".to_vec()),
    };

    let hdr = format!(
        "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        resp.len()
    );
    let _ = stream.write_all(hdr.as_bytes());
    let _ = stream.write_all(&resp);
}

#[test]
fn cluster_dispatcher_routes_audio_video_and_strictly_refuses_gpu7() {
    let _policy = PolicyEnvGuard::set(Some("reserved-llm:gpu7"), None);
    let mut worker_gpus = vec![GpuSlot {
        index: 0,
        name: "RTX 3090".to_string(),
        vram_gb: 24,
        role: GpuRole::AudioLipsync,
        allow: true,
        port: Some(18200),
    }];
    for idx in 1..=6 {
        worker_gpus.push(GpuSlot {
            index: idx,
            name: "RTX 3090".to_string(),
            vram_gb: 24,
            role: GpuRole::VideoSegment,
            allow: true,
            port: Some(18200 + idx as u16),
        });
    }
    worker_gpus.push(GpuSlot {
        index: 7,
        name: "RTX 3090".to_string(),
        vram_gb: 24,
        role: GpuRole::ReservedLlm,
        allow: false,
        port: Some(18207),
    });

    let cfg = ComputeClusterConfig {
        schema: SCHEMA_CLUSTER.to_string(),
        default_node: "local_a6000".to_string(),
        nodes: vec![
            ComputeNode {
                id: "local_a6000".to_string(),
                host: "127.0.0.1".to_string(),
                via: "direct".to_string(),
                allow: false,
                gpus: vec![GpuSlot {
                    index: 0,
                    name: "A6000".to_string(),
                    vram_gb: 48,
                    role: GpuRole::General,
                    allow: false,
                    port: Some(18191),
                }],
                why_not: Some("busy".to_string()),
            },
            ComputeNode {
                id: "reserved-llm".to_string(),
                host: "127.0.0.1".to_string(),
                via: "ssh_tunnel".to_string(),
                allow: true,
                gpus: worker_gpus,
                why_not: None,
            },
        ],
        never_gpus: vec!["reserved-llm:gpu7".to_string()],
    };

    let disp = ClusterDispatcher::new(cfg).expect("valid cluster");
    let audio_ep = disp.resolve(WorkloadKind::AudioLipsync, None, None).unwrap();
    assert_eq!(audio_ep.gpu_key, "reserved-llm:gpu0");

    let video_batch = disp.assign_parallel(WorkloadKind::VideoSegment, 6).unwrap();
    let keys: BTreeSet<String> = video_batch.into_iter().map(|e| e.gpu_key).collect();
    assert_eq!(keys.len(), 6);
    assert!(!keys.contains("reserved-llm:gpu0"));
    assert!(!keys.contains("reserved-llm:gpu7"));

    // Explicit GPU 7 request MUST be strictly refused
    let err_gpu7 = disp
        .resolve(WorkloadKind::VideoSegment, Some("reserved-llm"), Some(7))
        .expect_err("GPU 7 must be refused");
    assert!(matches!(err_gpu7, JobError::ServerRefused(_)));

    // Disabled local_a6000 MUST be refused
    let err_local = disp
        .resolve(WorkloadKind::General, Some("local_a6000"), Some(0))
        .expect_err("disabled node must be refused");
    assert!(matches!(err_local, JobError::ServerRefused(_)));
}

struct OnceHook(CrashPoint, bool);
impl CrashHook for OnceHook {
    fn on_point(&mut self, p: CrashPoint) -> JobResult<()> {
        if p == self.0 && !self.1 {
            self.1 = true;
            return Err(JobError::InjectedCrash(p));
        }
        Ok(())
    }
}

#[test]
fn job_queue_crash_resume_concurrency_restart_and_max_tries() {
    let _policy = PolicyEnvGuard::set(Some("reserved-llm:gpu7"), None);
    let dir = temp_dir("resilience");
    let mock = MockComfy::start();
    let good_mp4 = build_mp4(672, 384, 56, 1);
    let bad_dims_mp4 = build_mp4(320, 240, 10, 2);
    {
        let mut s = mock.state.lock().unwrap();
        s.delay_ms = 10;
        s.by_tag.insert("ok".to_string(), MockAction::Complete(good_mp4.clone()));
        s.by_tag.insert("queued".to_string(), MockAction::StayQueued);
        s.by_tag.insert("lie".to_string(), MockAction::Complete(bad_dims_mp4));
        s.by_tag.insert("err".to_string(), MockAction::Fail("mock OOM".to_string()));
    }

    let ep = ResolvedEndpoint {
        node_id: "mock".to_string(),
        gpu_index: 1,
        gpu_key: "mock:gpu1".to_string(),
        role: GpuRole::VideoSegment,
        url: format!("http://{}", mock.addr),
        via: "direct".to_string(),
    };
    let mgr = JobManager::new(&dir, ep).unwrap().with_allow_live_gpu(true);

    let mk = |seg: &str, seed: u64, tag: &str| {
        JobRequest::new(
            JobWant {
                kind: "video".to_string(),
                segment_id: seg.to_string(),
                size: [672, 384],
                frames: 56,
                mode: "h3".to_string(),
                seed,
            },
            json!({"tag": tag, "seed": seed}),
        )
    };
    let reqs = vec![
        mk("seg_1", 1, "ok"),
        mk("seg_2", 2, "ok"),
        mk("seg_3", 3, "queued"),
        mk("seg_4", 4, "lie"),
        mk("seg_5", 5, "err"),
    ];

    // Crash right after POST /prompt for job 0 -> resume -> 0 duplicate POSTs
    let mut hook = OnceHook(CrashPoint::AfterPostPrompt(0), false);
    assert!(matches!(
        mgr.submit_all_with_hook(&reqs, &mut hook),
        Err(JobError::InjectedCrash(CrashPoint::AfterPostPrompt(0)))
    ));
    mgr.submit_all(&reqs).expect("resume submit");
    assert_eq!(mock.state.lock().unwrap().post_log.len(), 5, "0 duplicate POSTs");

    // Two concurrent collectors collect ok jobs -> exact 1 take per ok job
    let barrier = Arc::new(Barrier::new(2));
    let mut hs = Vec::new();
    for _ in 0..2 {
        let b = Arc::clone(&barrier);
        let m = mgr.clone();
        hs.push(thread::spawn(move || {
            b.wait();
            m.collect(None, Duration::from_millis(5)).unwrap()
        }));
    }
    let r1 = hs.remove(0).join().unwrap();
    let r2 = hs.remove(0).join().unwrap();
    assert_eq!(r1.collected + r2.collected, 2);

    // Second pass exhausts max_tries=2 on lie + err jobs
    mgr.collect(None, Duration::from_millis(5)).unwrap();
    let sum = list_jobs(&dir).unwrap();
    assert_eq!(sum.done, 2);
    assert_eq!(sum.failed, 2);
    assert_eq!(sum.submitted, 1);

    // Simulate server restart -> queued seg_3 becomes lost & auto-resubmitted -> finishes!
    mock.restart();
    let lost_pass = mgr.collect(None, Duration::from_millis(5)).unwrap();
    assert_eq!(lost_pass.lost_and_resubmitted, 1);
    mock.finish_queued(good_mp4);
    let final_pass = mgr.collect(None, Duration::from_millis(5)).unwrap();
    assert_eq!(final_pass.collected, 1);
    assert_eq!(list_jobs(&dir).unwrap().done, 3);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn task_bridge_double_claim_expiry_and_approval_bypass() {
    let dir = temp_dir("tasks");
    let q = TaskQueue::new(&dir);
    let mk_task = |id: &str, kind: &str, schema: &str| TaskRecord {
        schema: SCHEMA_TASK.to_string(),
        id: id.to_string(),
        kind: kind.to_string(),
        tier: "T2".to_string(),
        asked_ko: "검수".to_string(),
        segment_id: Some("seg_01".to_string()),
        read: vec![],
        answer_schema: schema.to_string(),
        limit_min: 10,
        tries: 0,
        claimed_by: None,
        deadline_at: None,
    };

    // 1. Concurrent 8-thread race on 1 open task -> exact 1 winner
    q.enqueue(mk_task("t_race", "fix_request", SCHEMA_COMMANDS)).unwrap();
    let b = Arc::new(Barrier::new(8));
    let winners: Vec<_> = (0..8)
        .map(|i| {
            let b = Arc::clone(&b);
            let qc = q.clone();
            thread::spawn(move || {
                b.wait();
                qc.claim_one_at(&format!("a{i}"), 1_700_000_000).unwrap()
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .filter_map(|h| h.join().unwrap())
        .collect();
    assert_eq!(winners.len(), 1);

    // 2. Approval bypass & unregistered command rejected; valid command accepted
    assert!(matches!(
        q.answer_json(
            "t_race",
            &json!({"schema": SCHEMA_COMMANDS, "commands": [{"id": "finish_approve", "args": {}}]})
        ),
        Err(JobError::ApprovalBypassRejected(_))
    ));
    assert!(matches!(
        q.answer_json(
            "t_race",
            &json!({"schema": SCHEMA_COMMANDS, "commands": [{"id": "shell.exec", "args": {}}]})
        ),
        Err(JobError::Task(_))
    ));
    q.answer_json(
        "t_race",
        &json!({"schema": SCHEMA_COMMANDS, "commands": [{"id": "splice.plan", "args": {}}]}),
    )
    .expect("valid command accepted");
    assert_eq!(q.list_done().unwrap(), vec!["t_race"]);

    // 3. Expiry lifecycle: QA -> open (1st) -> expired with "look (no answer)" (2nd); fix_request stays open
    q.enqueue(mk_task("t_qa", "qa_review", SCHEMA_REVIEW_ANSWER)).unwrap();
    q.enqueue(mk_task("t_fix", "fix_request", SCHEMA_COMMANDS)).unwrap();
    let t0 = 1_700_000_000i64;
    q.claim_one_at("a", t0).unwrap().unwrap();
    q.claim_one_at("a", t0).unwrap().unwrap();
    let e1 = q.expire_stale_at(t0 + 15 * 60).unwrap();
    assert_eq!(e1.returned_to_open.len(), 2);

    q.claim_one_at("b", t0 + 20 * 60).unwrap().unwrap();
    q.claim_one_at("b", t0 + 20 * 60).unwrap().unwrap();
    let e2 = q.expire_stale_at(t0 + 40 * 60).unwrap();
    assert_eq!(e2.moved_to_expired, vec!["t_qa"]);
    assert_eq!(e2.user_fix_kept_open, vec!["t_fix"]);
    let outcome = q.load_expired_outcome("t_qa").unwrap().unwrap();
    assert_eq!(outcome.verdict, "look");
    assert_eq!(outcome.display, "look (no answer)");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn discover_available_gpus_filters_disallowed_and_ahn_gpu7() {
    let _policy = PolicyEnvGuard::set(Some("reserved-llm:gpu7"), None);
    let cfg = ComputeClusterConfig {
        schema: SCHEMA_CLUSTER.to_string(),
        default_node: "local_a6000".to_string(),
        nodes: vec![
            ComputeNode {
                id: "local_a6000".to_string(),
                host: "127.0.0.1".to_string(),
                via: "direct".to_string(),
                allow: false,
                gpus: vec![GpuSlot {
                    index: 0,
                    name: "RTX A6000".to_string(),
                    vram_gb: 48,
                    role: GpuRole::General,
                    allow: false,
                    port: Some(18191),
                }],
                why_not: Some("disabled in test".to_string()),
            },
            ComputeNode {
                id: "reserved-llm".to_string(),
                host: "reserved-llm".to_string(),
                via: "ssh".to_string(),
                allow: true,
                gpus: vec![
                    GpuSlot {
                        index: 0,
                        name: "RTX 3090".to_string(),
                        vram_gb: 24,
                        role: GpuRole::AudioLipsync,
                        allow: true,
                        port: Some(8188),
                    },
                    GpuSlot {
                        index: 1,
                        name: "RTX 3090".to_string(),
                        vram_gb: 24,
                        role: GpuRole::VideoSegment,
                        allow: true,
                        port: Some(8189),
                    },
                    GpuSlot {
                        index: 2,
                        name: "RTX 3090".to_string(),
                        vram_gb: 24,
                        role: GpuRole::VideoSegment,
                        allow: false,
                        port: Some(8190),
                    },
                    GpuSlot {
                        index: 7,
                        name: "RTX 3090".to_string(),
                        vram_gb: 24,
                        role: GpuRole::ReservedLlm,
                        allow: false,
                        port: None,
                    },
                ],
                why_not: None,
            },
        ],
        never_gpus: vec!["reserved-llm:gpu7".to_string()],
    };
    let disp = ClusterDispatcher::new(cfg).expect("valid dispatcher");

    let video = disp.discover_available_gpus(WorkloadKind::VideoSegment);
    assert_eq!(video.len(), 1);
    assert_eq!(video[0].gpu_key, "reserved-llm:gpu1");

    let audio = disp.discover_available_gpus(WorkloadKind::AudioLipsync);
    assert_eq!(audio.len(), 1);
    assert_eq!(audio[0].gpu_key, "reserved-llm:gpu0");

    assert!(video.iter().all(|e| e.gpu_key != "reserved-llm:gpu7"));
    assert!(audio.iter().all(|e| e.gpu_key != "reserved-llm:gpu7"));
}

#[test]
fn vcue_reserved_gpus_env_blocks_custom_host_in_dispatcher_and_job_manager() {
    let ws = temp_dir("policy_fail_closed");
    let missing = ws.join("missing_policy.json");

    // 0. Fail-closed: when both VCUE_RESERVED_GPUS and local policy file are unset, live submit is refused!
    {
        let _guard = PolicyEnvGuard::set(None, Some(&missing));
        let ep_ok = ResolvedEndpoint {
            node_id: "local_a6000".to_string(),
            gpu_index: 0,
            gpu_key: "local_a6000:gpu0".to_string(),
            role: GpuRole::General,
            url: "http://127.0.0.1:19109".to_string(),
            via: "direct".to_string(),
        };
        let mgr_fc = JobManager::new(&ws, ep_ok).unwrap().with_allow_live_gpu(true);
        let req = JobRequest::new(
            JobWant {
                kind: "still".to_string(),
                segment_id: "seg_fc".to_string(),
                size: [512, 288],
                frames: 1,
                mode: "keyframe".to_string(),
                seed: 1,
            },
            json!({"node": "fail_closed_test"}),
        );
        let err = mgr_fc
            .submit_all(&[req])
            .expect_err("unconfigured policy must fail-closed");
        assert!(matches!(err, JobError::ServerRefused(ref m) if m.contains("fail-closed")));
    }

    let _restore = PolicyEnvGuard::set(Some("custom-host:gpu7"), Some(&missing));

    // 1. ClusterDispatcher::new refuses allow=true on env-reserved target
    let bad_cfg = ComputeClusterConfig {
        schema: SCHEMA_CLUSTER.to_string(),
        default_node: "custom-host".to_string(),
        nodes: vec![ComputeNode {
            id: "custom-host".to_string(),
            host: "127.0.0.1".to_string(),
            via: "ssh_tunnel".to_string(),
            allow: true,
            gpus: vec![GpuSlot {
                index: 7,
                name: "RTX 3090".to_string(),
                vram_gb: 24,
                role: GpuRole::VideoSegment,
                allow: true,
                port: Some(19107),
            }],
            why_not: None,
        }],
        never_gpus: vec![],
    };
    assert!(matches!(
        ClusterDispatcher::new(bad_cfg),
        Err(JobError::ServerRefused(_))
    ));

    // 2. Valid config with custom-host:gpu7 disabled + custom-host:gpu1 allowed
    let good_cfg = ComputeClusterConfig {
        schema: SCHEMA_CLUSTER.to_string(),
        default_node: "custom-host".to_string(),
        nodes: vec![ComputeNode {
            id: "custom-host".to_string(),
            host: "127.0.0.1".to_string(),
            via: "ssh_tunnel".to_string(),
            allow: true,
            gpus: vec![
                GpuSlot {
                    index: 1,
                    name: "RTX 3090".to_string(),
                    vram_gb: 24,
                    role: GpuRole::VideoSegment,
                    allow: true,
                    port: Some(19101),
                },
                GpuSlot {
                    index: 7,
                    name: "RTX 3090".to_string(),
                    vram_gb: 24,
                    role: GpuRole::VideoSegment,
                    allow: false,
                    port: Some(19107),
                },
            ],
            why_not: None,
        }],
        never_gpus: vec![],
    };
    let disp = ClusterDispatcher::new(good_cfg).expect("valid custom cluster");
    let avail = disp.discover_available_gpus(WorkloadKind::VideoSegment);
    assert_eq!(avail.len(), 1);
    assert_eq!(avail[0].gpu_key, "custom-host:gpu1");
    assert!(matches!(
        disp.resolve(WorkloadKind::VideoSegment, Some("custom-host"), Some(7)),
        Err(JobError::ServerRefused(_))
    ));
    assert!(matches!(
        disp.resolve(WorkloadKind::VideoSegment, Some("reserved-llm"), Some(7)),
        Err(JobError::ServerRefused(_))
    ));

    // 3. JobManager refuses live submission to custom-host:gpu7 even with allow_live_gpu=true
    let ws = std::env::temp_dir().join(format!("vcue_env_res_gpu_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&ws);
    let ep = ResolvedEndpoint {
        node_id: "custom-host".to_string(),
        gpu_index: 7,
        gpu_key: "custom-host:gpu7".to_string(),
        role: GpuRole::VideoSegment,
        url: "http://127.0.0.1:19107".to_string(),
        via: "ssh_tunnel".to_string(),
    };
    let mgr = JobManager::new(&ws, ep)
        .expect("new manager")
        .with_allow_live_gpu(true);
    let req = JobRequest::new(
        JobWant {
            kind: "still".to_string(),
            segment_id: "seg_env_guard".to_string(),
            size: [512, 288],
            frames: 1,
            mode: "keyframe".to_string(),
            seed: 7,
        },
        json!({"node": "env_guard_test"}),
    );
    let err = mgr
        .submit_all(&[req])
        .expect_err("VCUE_RESERVED_GPUS target must be refused");
    assert!(matches!(err, JobError::ServerRefused(_)));
    let _ = std::fs::remove_dir_all(&ws);
}
