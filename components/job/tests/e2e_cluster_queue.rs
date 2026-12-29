use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use vcue_job::crypto::{attempt_prompt_id, deterministic_take_id, sha256_hex};
use vcue_job::{
    list_jobs, ClusterDispatcher, CrashHook, CrashPoint, JobError, JobManager, JobRequest,
    JobResult, JobState, JobWant, WorkloadKind, SCHEMA_JOB, SCHEMA_TAKE,
};
use vcue_model::{ComputeClusterConfig, ComputeNode, GpuRole, GpuSlot, SCHEMA_CLUSTER};

static DIR_SEQ: AtomicU64 = AtomicU64::new(1);
static POLICY_LOCK: Mutex<()> = Mutex::new(());

#[allow(dead_code)]
struct PolicyGuard(std::sync::MutexGuard<'static, ()>, Option<std::ffi::OsString>, Option<std::ffi::OsString>);
impl Drop for PolicyGuard {
    fn drop(&mut self) {
        if let Some(s) = &self.1 { std::env::set_var(vcue_model::ENV_VCUE_RESERVED_GPUS, s); } else { std::env::remove_var(vcue_model::ENV_VCUE_RESERVED_GPUS); }
        if let Some(s) = &self.2 { std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, s); } else { std::env::remove_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH); }
    }
}
fn with_test_gpu_policy() -> PolicyGuard {
    let g = POLICY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (r, p) = (std::env::var_os(vcue_model::ENV_VCUE_RESERVED_GPUS), std::env::var_os(vcue_model::ENV_VCUE_GPU_POLICY_PATH));
    std::env::set_var(vcue_model::ENV_VCUE_RESERVED_GPUS, "reserved-llm:gpu7");
    std::env::remove_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH);
    PolicyGuard(g, r, p)
}

fn e2e_scratch_dir(prefix: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = base.join(format!("job_e2e_{prefix}_{}_{}", std::process::id(), seq));
    fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

/// Build a valid PNG container with exact magic, IHDR chunk, and CRC32.
fn build_valid_png(width: u32, height: u32, salt: u8) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc: u32 = 0xFFFF_FFFF;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    fn push_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(data);
        let mut crc_in = Vec::with_capacity(4 + data.len());
        crc_in.extend_from_slice(tag);
        crc_in.extend_from_slice(data);
        out.extend_from_slice(&crc32(&crc_in).to_be_bytes());
    }

    let mut out = Vec::new();
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(2); // RGB
    ihdr.push(0); // compression
    ihdr.push(0); // filter
    ihdr.push(0); // interlace
    push_chunk(&mut out, b"IHDR", &ihdr);

    // Minimal IDAT payload (valid header/dims check + deterministic per-salt bytes)
    let idat = [0x78, 0x9C, 0x63, 0x00, 0x00, salt, 0x00, 0x01];
    push_chunk(&mut out, b"IDAT", &idat);
    push_chunk(&mut out, b"IEND", &[]);
    out
}

#[derive(Default)]
struct MockComfyState {
    requests_seen: Vec<(String, String)>,
    queue: Vec<String>,
    history: BTreeMap<String, Value>,
    files: BTreeMap<String, Vec<u8>>,
    post_ids: Vec<String>,
    png_w: u32,
    png_h: u32,
    salt: u8,
}

struct MockComfyNode {
    addr: SocketAddr,
    state: Arc<Mutex<MockComfyState>>,
    total_hits: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockComfyNode {
    fn start(png_w: u32, png_h: u32, salt: u8) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1:0");
        listener.set_nonblocking(true).expect("set nonblocking");
        let addr = listener.local_addr().expect("local addr");
        let state = Arc::new(Mutex::new(MockComfyState {
            png_w,
            png_h,
            salt,
            ..Default::default()
        }));
        let total_hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));

        let st = Arc::clone(&state);
        let hits = Arc::clone(&total_hits);
        let sp = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            while !sp.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        hits.fetch_add(1, Ordering::SeqCst);
                        let s = Arc::clone(&st);
                        thread::spawn(move || serve_http(stream, s));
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
            total_hits,
            stop,
            handle: Some(handle),
        }
    }

    fn hits(&self) -> usize {
        self.total_hits.load(Ordering::SeqCst)
    }

    fn post_count(&self) -> usize {
        self.state.lock().unwrap().post_ids.len()
    }
}

impl Drop for MockComfyNode {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn serve_http(mut stream: TcpStream, state: Arc<Mutex<MockComfyState>>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let (mut header_end, mut content_len) = (None, 0usize);
    loop {
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if header_end.is_none() {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(pos + 4);
                        for line in String::from_utf8_lossy(&buf[..pos]).lines() {
                            if let Some((k, v)) = line.split_once(':') {
                                if k.trim().eq_ignore_ascii_case("content-length") {
                                    content_len = v.trim().parse().unwrap_or(0);
                                }
                            }
                        }
                    }
                }
                if let Some(end) = header_end {
                    if buf.len() >= end + content_len {
                        break;
                    }
                }
            }
            Err(_) => break,
        }
    }
    let Some(end) = header_end else { return };
    let first_line = String::from_utf8_lossy(&buf[..end - 4])
        .lines()
        .next()
        .unwrap_or("")
        .to_string();
    let mut parts = first_line.split_whitespace();
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let body = &buf[end..buf.len().min(end + content_len)];

    let (status, content_type, resp) = {
        let mut s = state.lock().unwrap();
        s.requests_seen.push((method.to_string(), target.to_string()));
        match (method, target) {
            ("GET", "/queue") => {
                let pending: Vec<Value> = s
                    .queue
                    .iter()
                    .enumerate()
                    .map(|(i, p)| json!([i, p]))
                    .collect();
                (
                    200,
                    "application/json",
                    serde_json::to_vec(&json!({
                        "queue_running": [],
                        "queue_pending": pending
                    }))
                    .unwrap(),
                )
            }
            ("GET", p) if p.starts_with("/history/") => {
                let pid = p.trim_start_matches("/history/");
                let val = s
                    .history
                    .get(pid)
                    .map(|e| json!({ pid: e }))
                    .unwrap_or_else(|| json!({}));
                (200, "application/json", serde_json::to_vec(&val).unwrap())
            }
            ("POST", "/prompt") => {
                let req: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
                let pid = req
                    .get("prompt_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                s.post_ids.push(pid.clone());
                let fname = format!("{pid}.png");
                let png = build_valid_png(s.png_w, s.png_h, s.salt.wrapping_add(s.post_ids.len() as u8));
                s.files.insert(fname.clone(), png);
                s.history.insert(
                    pid.clone(),
                    json!({
                        "status": { "status_str": "success", "completed": true, "messages": [["execution_start", {"prompt_id": pid, "timestamp": 1_735_400_000_000u64}], ["execution_success", {"prompt_id": pid, "timestamp": 1_735_400_001_250u64}]] },
                        "outputs": { "9": { "images": [{ "filename": fname, "subfolder": "", "type": "output" }] } }
                    }),
                );
                (
                    200,
                    "application/json",
                    serde_json::to_vec(&json!({ "prompt_id": pid })).unwrap(),
                )
            }
            ("GET", p) if p.starts_with("/view?") => {
                let fname = p
                    .trim_start_matches("/view?")
                    .split('&')
                    .find_map(|kv| {
                        kv.split_once('=')
                            .filter(|(k, _)| *k == "filename")
                            .map(|(_, v)| v)
                    })
                    .unwrap_or("");
                if let Some(bytes) = s.files.get(fname) {
                    (200, "image/png", bytes.clone())
                } else {
                    (404, "text/plain", b"not found".to_vec())
                }
            }
            _ => (404, "text/plain", b"not found".to_vec()),
        }
    };

    let hdr = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        resp.len()
    );
    let _ = stream.write_all(hdr.as_bytes());
    let _ = stream.write_all(&resp);
    let _ = stream.flush();
}

struct OnceCrashHook(CrashPoint, bool);

impl CrashHook for OnceCrashHook {
    fn on_point(&mut self, point: CrashPoint) -> JobResult<()> {
        if point == self.0 && !self.1 {
            self.1 = true;
            return Err(JobError::InjectedCrash(point));
        }
        Ok(())
    }
}

fn build_cluster_config(
    local_port: u16,
    gpu1_port: u16,
    worker_ports: [u16; 8],
) -> ComputeClusterConfig {
    let mut worker_gpus = vec![GpuSlot {
        index: 0,
        name: "RTX 3090".to_string(),
        vram_gb: 24,
        role: GpuRole::AudioLipsync,
        allow: true,
        port: Some(worker_ports[0]),
    }];
    for idx in 1..=6u32 {
        worker_gpus.push(GpuSlot {
            index: idx,
            name: "RTX 3090".to_string(),
            vram_gb: 24,
            role: GpuRole::VideoSegment,
            allow: true,
            port: Some(worker_ports[idx as usize]),
        });
    }
    worker_gpus.push(GpuSlot {
        index: 7,
        name: "RTX 3090".to_string(),
        vram_gb: 24,
        role: GpuRole::ReservedLlm,
        allow: false,
        port: Some(worker_ports[7]),
    });

    ComputeClusterConfig {
        schema: SCHEMA_CLUSTER.to_string(),
        default_node: "reserved-llm".to_string(),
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
                    port: Some(local_port),
                }],
                why_not: Some("Awaiting Ch08 completion".to_string()),
            },
            ComputeNode {
                id: "gpu1".to_string(),
                host: "127.0.0.1".to_string(),
                via: "slurm_tunnel".to_string(),
                allow: false,
                gpus: vec![GpuSlot {
                    index: 0,
                    name: "RTX A6000".to_string(),
                    vram_gb: 48,
                    role: GpuRole::General,
                    allow: false,
                    port: Some(gpu1_port),
                }],
                why_not: Some("Node disabled".to_string()),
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
    }
}

fn verify_job_lifecycle(
    workspace: &Path,
    node: &MockComfyNode,
    req: &JobRequest,
    expected_gpu_key: &str,
) {
    let job_id = req.job_id();
    let expected_pid = attempt_prompt_id(&job_id, 1);
    let take_id = deterministic_take_id(&job_id);

    let store = vcue_job::JobStore::new(workspace);
    let job = store.load_job(&job_id).expect("load job");
    assert_eq!(job.schema, SCHEMA_JOB);
    assert_eq!(job.target_gpu, expected_gpu_key);
    assert_eq!(job.state, JobState::Done);
    assert_eq!(job.tries, 1);

    let states: Vec<JobState> = job.history.iter().map(|h| h.state).collect();
    assert_eq!(
        states,
        vec![JobState::Planned, JobState::Submitted, JobState::Done],
        "expected atomic planned -> submitted -> done transitions"
    );
    assert!(
        job.history[1]
            .note
            .as_deref()
            .unwrap_or("")
            .contains(&expected_pid),
        "submitted note should record deterministic UUIDv5 prompt_id"
    );

    let take = store
        .load_take(&take_id)
        .expect("load take")
        .expect("take json must exist");
    assert_eq!(take.schema, SCHEMA_TAKE);
    assert_eq!(take.job_id, job_id);
    assert_eq!(take.target_gpu, expected_gpu_key);
    assert_eq!(take.width, req.want.size[0]);
    assert_eq!(take.height, req.want.size[1]);
    assert_eq!(take.frames, 1);

    let out_file = store.take_dir(&take_id).join("out.png");
    let png_bytes = fs::read(&out_file).expect("read downloaded PNG");
    assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(sha256_hex(&png_bytes), take.output.sha256);

    // Confirm server received exact UUIDv5 prompt_id and /queue + /history + /view sequence
    let s = node.state.lock().unwrap();
    assert!(s.post_ids.contains(&expected_pid));
    assert!(s.requests_seen.iter().any(|(m, p)| m == "GET" && p == "/queue"));
    assert!(s
        .requests_seen
        .iter()
        .any(|(m, p)| m == "GET" && p == &format!("/history/{expected_pid}")));
    assert!(s
        .requests_seen
        .iter()
        .any(|(m, p)| m == "GET" && p.starts_with("/view?")));
}

#[test]
fn e2e_cluster_routing_guards_queue_lifecycle_and_crash_recovery() {
    let _policy_guard = with_test_gpu_policy();
    // Ephemeral loopback mock ComfyUI servers (NEVER 127.0.0.1:18191!)
    let mock_audio_gpu0 = MockComfyNode::start(256, 256, 10);
    let mock_video_gpu1 = MockComfyNode::start(512, 288, 20);
    let mock_video_gpu2 = MockComfyNode::start(512, 288, 30);

    // Sentinel mocks for forbidden/disabled GPUs — MUST receive 0 requests
    let sentinel_local_a6000 = MockComfyNode::start(64, 64, 90);
    let sentinel_gpu1 = MockComfyNode::start(64, 64, 91);
    let sentinel_reserved_gpu7 = MockComfyNode::start(64, 64, 99);

    let worker_ports = [
        mock_audio_gpu0.addr.port(),
        mock_video_gpu1.addr.port(),
        mock_video_gpu2.addr.port(),
        18293,
        18294,
        18295,
        18296,
        sentinel_reserved_gpu7.addr.port(),
    ];
    let cfg = build_cluster_config(
        sentinel_local_a6000.addr.port(),
        sentinel_gpu1.addr.port(),
        worker_ports,
    );

    let dispatcher = ClusterDispatcher::new(cfg.clone()).expect("valid cluster config");

    // 1. AudioLipsync routes strictly to reserved-llm:gpu0
    let audio_ep = dispatcher
        .resolve(WorkloadKind::AudioLipsync, None, None)
        .expect("resolve audio");
    assert_eq!(audio_ep.gpu_key, "reserved-llm:gpu0");
    assert_eq!(audio_ep.url, format!("http://127.0.0.1:{}", mock_audio_gpu0.addr.port()));

    // 2. VideoSegment distributes across reserved-llm:gpu1..6
    let video_assigned = dispatcher
        .assign_parallel(WorkloadKind::VideoSegment, 12)
        .expect("assign video parallel");
    assert_eq!(video_assigned.len(), 12);
    let video_keys: BTreeSet<String> = video_assigned.iter().map(|e| e.gpu_key.clone()).collect();
    assert_eq!(
        video_keys,
        (1..=6)
            .map(|i| format!("reserved-llm:gpu{i}"))
            .collect::<BTreeSet<_>>()
    );
    assert!(!video_keys.contains("reserved-llm:gpu0"));
    assert!(!video_keys.contains("reserved-llm:gpu7"));

    // 3. Strictly refuse local_a6000:gpu0, gpu1:gpu0, and reserved-llm:gpu7
    for (node, gpu) in [("local_a6000", 0), ("gpu1", 0), ("reserved-llm", 7)] {
        let err = dispatcher
            .resolve(WorkloadKind::General, Some(node), Some(gpu))
            .expect_err("forbidden/disabled GPU must be refused");
        assert!(
            matches!(err, JobError::ServerRefused(_)),
            "expected ServerRefused for {node}:gpu{gpu}, got {err:?}"
        );
    }
    let err_gpu7_video = dispatcher
        .resolve(WorkloadKind::VideoSegment, Some("reserved-llm"), Some(7))
        .expect_err("gpu7 must be refused for VideoSegment");
    assert!(matches!(err_gpu7_video, JobError::ServerRefused(_)));

    // 4. Malformed config with allow=true on reserved-llm:gpu7 MUST fail validation
    let mut bad_cfg = cfg;
    let worker_node = bad_cfg
        .nodes
        .iter_mut()
        .find(|n| n.id == "reserved-llm")
        .unwrap();
    let gpu7 = worker_node.gpus.iter_mut().find(|g| g.index == 7).unwrap();
    gpu7.allow = true;
    assert!(matches!(
        ClusterDispatcher::new(bad_cfg),
        Err(JobError::ServerRefused(_))
    ));

    // 5. Full crash-safe lifecycle on reserved-llm:gpu0 (audio_lipsync), gpu1 & gpu2 (video_segment)
    let ws_audio = e2e_scratch_dir("audio_gpu0");
    let ws_gpu1 = e2e_scratch_dir("video_gpu1");
    let ws_gpu2 = e2e_scratch_dir("video_gpu2");

    let ep_gpu1 = dispatcher
        .resolve(WorkloadKind::VideoSegment, Some("reserved-llm"), Some(1))
        .unwrap();
    let ep_gpu2 = dispatcher
        .resolve(WorkloadKind::VideoSegment, Some("reserved-llm"), Some(2))
        .unwrap();

    let mgr_audio = JobManager::new(&ws_audio, audio_ep)
        .unwrap()
        .with_allow_live_gpu(true);
    let mgr_gpu1 = JobManager::new(&ws_gpu1, ep_gpu1)
        .unwrap()
        .with_allow_live_gpu(true);
    let mgr_gpu2 = JobManager::new(&ws_gpu2, ep_gpu2)
        .unwrap()
        .with_allow_live_gpu(true);

    let req_audio = JobRequest::new(
        JobWant {
            kind: "still".to_string(),
            segment_id: "gen09_lipsync_01".to_string(),
            size: [256, 256],
            frames: 1,
            mode: "lipsync_preview".to_string(),
            seed: 101,
        },
        json!({"node": "audio_lipsync", "seed": 101}),
    );
    let req_v1 = JobRequest::new(
        JobWant {
            kind: "still".to_string(),
            segment_id: "gen09_seg_01".to_string(),
            size: [512, 288],
            frames: 1,
            mode: "keyframe".to_string(),
            seed: 201,
        },
        json!({"node": "video_segment", "seed": 201}),
    );
    let req_v2 = JobRequest::new(
        JobWant {
            kind: "still".to_string(),
            segment_id: "gen09_seg_02".to_string(),
            size: [512, 288],
            frames: 1,
            mode: "keyframe".to_string(),
            seed: 202,
        },
        json!({"node": "video_segment", "seed": 202}),
    );

    // Crash right after POST /prompt on gpu1, then resume -> MUST NOT double-submit!
    let mut crash_hook = OnceCrashHook(CrashPoint::AfterPostPrompt(0), false);
    assert!(matches!(
        mgr_gpu1.submit_all_with_hook(&[req_v1.clone()], &mut crash_hook),
        Err(JobError::InjectedCrash(CrashPoint::AfterPostPrompt(0)))
    ));
    assert_eq!(mock_video_gpu1.post_count(), 1);
    let resume_rep = mgr_gpu1
        .submit_all(&[req_v1.clone()])
        .expect("resume submit on gpu1");
    assert_eq!(resume_rep.submitted, 0, "crash resume must not double-submit");
    assert_eq!(resume_rep.already_on_server, 1);
    assert_eq!(mock_video_gpu1.post_count(), 1);

    // Submit audio (gpu0) and video (gpu2) cleanly
    let rep_audio = mgr_audio.submit_all(&[req_audio.clone()]).expect("submit audio");
    assert_eq!(rep_audio.submitted, 1);
    let rep_v2 = mgr_gpu2.submit_all(&[req_v2.clone()]).expect("submit gpu2");
    assert_eq!(rep_v2.submitted, 1);

    // Collect all three
    assert_eq!(mgr_audio.collect(None, Duration::from_millis(5)).unwrap().collected, 1);
    assert_eq!(mgr_gpu1.collect(None, Duration::from_millis(5)).unwrap().collected, 1);
    assert_eq!(mgr_gpu2.collect(None, Duration::from_millis(5)).unwrap().collected, 1);

    assert_eq!(list_jobs(&ws_audio).unwrap().done, 1);
    assert_eq!(list_jobs(&ws_gpu1).unwrap().done, 1);
    assert_eq!(list_jobs(&ws_gpu2).unwrap().done, 1);

    verify_job_lifecycle(&ws_audio, &mock_audio_gpu0, &req_audio, "reserved-llm:gpu0");
    verify_job_lifecycle(&ws_gpu1, &mock_video_gpu1, &req_v1, "reserved-llm:gpu1");
    verify_job_lifecycle(&ws_gpu2, &mock_video_gpu2, &req_v2, "reserved-llm:gpu2");

    // 6. Sentinel verification: forbidden/disabled servers MUST have received 0 HTTP requests
    assert_eq!(sentinel_reserved_gpu7.hits(), 0, "reserved-llm:gpu7 must NEVER be hit");
    assert_eq!(sentinel_local_a6000.hits(), 0, "local_a6000 must NEVER be hit");
    assert_eq!(sentinel_gpu1.hits(), 0, "gpu1 must NEVER be hit");

    // Cleanup scratch dirs
    let _ = fs::remove_dir_all(&ws_audio);
    let _ = fs::remove_dir_all(&ws_gpu1);
    let _ = fs::remove_dir_all(&ws_gpu2);
}

#[test]
fn shared_workspace_gpu_filter_isolates_submit_collect_and_cancel_job() {
    let _policy_guard = with_test_gpu_policy();
    let mock_audio_gpu0 = MockComfyNode::start(256, 256, 41);
    let mock_video_gpu1 = MockComfyNode::start(512, 288, 42);
    let sentinel_local = MockComfyNode::start(64, 64, 90);
    let sentinel_gpu1 = MockComfyNode::start(64, 64, 91);
    let sentinel_gpu7 = MockComfyNode::start(64, 64, 99);

    let worker_ports = [
        mock_audio_gpu0.addr.port(),
        mock_video_gpu1.addr.port(),
        18392,
        18393,
        18394,
        18395,
        18396,
        sentinel_gpu7.addr.port(),
    ];
    let cfg = build_cluster_config(
        sentinel_local.addr.port(),
        sentinel_gpu1.addr.port(),
        worker_ports,
    );
    let dispatcher = ClusterDispatcher::new(cfg).expect("valid cluster config");

    let ep_gpu0 = dispatcher
        .resolve(WorkloadKind::AudioLipsync, Some("reserved-llm"), Some(0))
        .unwrap();
    let ep_gpu1 = dispatcher
        .resolve(WorkloadKind::VideoSegment, Some("reserved-llm"), Some(1))
        .unwrap();

    // ONE shared workspace holding planned jobs for BOTH reserved-llm:gpu0 and reserved-llm:gpu1
    let ws = e2e_scratch_dir("shared_gpu_filter");
    let gpu0_mgr = JobManager::new(&ws, ep_gpu0)
        .unwrap()
        .with_allow_live_gpu(true);
    let gpu1_mgr = JobManager::new(&ws, ep_gpu1)
        .unwrap()
        .with_allow_live_gpu(true);

    let req_audio = JobRequest::new(
        JobWant {
            kind: "still".to_string(),
            segment_id: "shared_audio_01".to_string(),
            size: [256, 256],
            frames: 1,
            mode: "audio_lipsync".to_string(),
            seed: 501,
        },
        json!({"node": "audio_lipsync", "seed": 501}),
    );
    let req_audio_cancel = JobRequest::new(
        JobWant {
            kind: "still".to_string(),
            segment_id: "shared_audio_02".to_string(),
            size: [256, 256],
            frames: 1,
            mode: "audio_lipsync".to_string(),
            seed: 502,
        },
        json!({"node": "audio_lipsync", "seed": 502}),
    );
    let req_video = JobRequest::new(
        JobWant {
            kind: "still".to_string(),
            segment_id: "shared_video_01".to_string(),
            size: [512, 288],
            frames: 1,
            mode: "video_segment".to_string(),
            seed: 601,
        },
        json!({"node": "video_segment", "seed": 601}),
    );

    // Pre-plan jobs on disk for both GPUs without submitting yet (crash right after plan write)
    let mut stop_plan_a0 = OnceCrashHook(CrashPoint::AfterPlanWrite(0), false);
    assert!(matches!(
        gpu0_mgr.submit_all_with_hook(&[req_audio.clone()], &mut stop_plan_a0),
        Err(JobError::InjectedCrash(CrashPoint::AfterPlanWrite(0)))
    ));
    let mut stop_plan_a1 = OnceCrashHook(CrashPoint::AfterPlanWrite(0), false);
    assert!(matches!(
        gpu0_mgr.submit_all_with_hook(&[req_audio_cancel.clone()], &mut stop_plan_a1),
        Err(JobError::InjectedCrash(CrashPoint::AfterPlanWrite(0)))
    ));
    let mut stop_plan_v0 = OnceCrashHook(CrashPoint::AfterPlanWrite(0), false);
    assert!(matches!(
        gpu1_mgr.submit_all_with_hook(&[req_video.clone()], &mut stop_plan_v0),
        Err(JobError::InjectedCrash(CrashPoint::AfterPlanWrite(0)))
    ));
    assert_eq!(mock_audio_gpu0.hits(), 0);
    assert_eq!(mock_video_gpu1.hits(), 0);

    // Cancel one pending audio job cleanly before submitting
    let cancelled = gpu0_mgr
        .store()
        .cancel_job(&req_audio_cancel.job_id(), "user aborted")
        .expect("cancel planned job");
    assert_eq!(cancelled.state, JobState::Failed);
    assert_eq!(cancelled.error.as_deref(), Some("cancelled: user aborted"));
    assert_eq!(
        cancelled.history.last().map(|h| h.state),
        Some(JobState::Failed)
    );

    // Run gpu1_mgr.submit_all(&[]) -> MUST submit ONLY reserved-llm:gpu1 video job!
    let rep_v = gpu1_mgr.submit_all(&[]).expect("gpu1 submit_all");
    assert_eq!(rep_v.submitted, 1);
    assert_eq!(mock_video_gpu1.post_count(), 1);
    assert_eq!(
        mock_audio_gpu0.hits(),
        0,
        "gpu0 server must receive 0 requests from gpu1_mgr"
    );
    let audio_still_planned = gpu0_mgr.store().load_job(&req_audio.job_id()).unwrap();
    assert_eq!(
        audio_still_planned.state,
        JobState::Planned,
        "gpu0 audio job must remain Planned after gpu1_mgr.submit_all"
    );

    // Run gpu1_mgr.collect -> MUST collect ONLY reserved-llm:gpu1 video job, never touch gpu0 job!
    let col_v = gpu1_mgr
        .collect(None, Duration::from_millis(5))
        .expect("gpu1 collect");
    assert_eq!(col_v.collected, 1);
    assert_eq!(col_v.submitted_unblocked, 0);
    assert_eq!(mock_video_gpu1.post_count(), 1);
    assert_eq!(mock_audio_gpu0.hits(), 0);
    assert_eq!(
        gpu0_mgr.store().load_job(&req_audio.job_id()).unwrap().state,
        JobState::Planned
    );

    // Cancelling an already-Done video job MUST fail cleanly
    assert!(gpu1_mgr
        .store()
        .cancel_job(&req_video.job_id(), "too late")
        .is_err());

    // Now gpu0_mgr submits & collects ONLY the remaining reserved-llm:gpu0 audio job
    let rep_a = gpu0_mgr.submit_all(&[]).expect("gpu0 submit_all");
    assert_eq!(rep_a.submitted, 1);
    assert_eq!(mock_audio_gpu0.post_count(), 1);
    assert_eq!(
        mock_video_gpu1.post_count(),
        1,
        "gpu1 server must receive 0 audio requests"
    );
    let col_a = gpu0_mgr
        .collect(None, Duration::from_millis(5))
        .expect("gpu0 collect");
    assert_eq!(col_a.collected, 1);
    assert_eq!(mock_video_gpu1.post_count(), 1);

    let summary = list_jobs(&ws).unwrap();
    assert_eq!(summary.total, 3);
    assert_eq!(summary.done, 2);
    assert_eq!(summary.failed, 1);

    let _ = fs::remove_dir_all(&ws);
}
