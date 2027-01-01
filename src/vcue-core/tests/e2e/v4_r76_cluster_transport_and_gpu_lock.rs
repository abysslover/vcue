//! E2E tests for VCUE Pillar 2 (v0.0.62):
//! - Native `vcue_cluster.json` transport profiles (`http | ssh-tunnel | slurm-srun`) with
//!   backwards compatibility for legacy cluster files and zero `.sh` / Python wrappers.
//! - Hard `reserved_gpus` guard rejecting reserved slots with explicit `ReservedGpuBlocked` error.
//! - Independent `(node_id, gpu_index)` OS `flock` locking (`<node>_gpu<idx>.lock`) allowing
//!   concurrent execution on GPU 0 and GPU 1 of the same node while blocking duplicate GPU 0 locks.

use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use vcue_core::v4_sample::create_gen09_sample_project;
use vcue_core::{dispatch, DispatchOptions};
use vcue_job::{
    canonical_node_gpu_stem, node_gpu_lock_path, resolve_node_gpu_transport,
    resolve_node_gpu_transport_from_file, try_acquire_node_gpu_lock, TransportPlan,
};
use vcue_model::{
    ClusterTransportConfig, ClusterTransportKind, ComputeClusterConfig, GpuRole,
    ENV_VCUE_GPU_POLICY_PATH, ENV_VCUE_RESERVED_GPUS, SCHEMA_CLUSTER,
};

struct EnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_res: Option<String>,
    prev_pol: Option<String>,
    prev_tmp: Option<String>,
}

impl EnvGuard {
    fn set(tmp_dir: &Path, reserved: Option<&str>, policy_path: Option<&Path>) -> Self {
        let lock = crate::env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let prev_res = std::env::var(ENV_VCUE_RESERVED_GPUS).ok();
        let prev_pol = std::env::var(ENV_VCUE_GPU_POLICY_PATH).ok();
        let prev_tmp = std::env::var("TMPDIR").ok();
        fs::create_dir_all(tmp_dir).unwrap();
        std::env::set_var("TMPDIR", tmp_dir);
        match reserved {
            Some(v) => std::env::set_var(ENV_VCUE_RESERVED_GPUS, v),
            None => std::env::remove_var(ENV_VCUE_RESERVED_GPUS),
        }
        match policy_path {
            Some(p) => std::env::set_var(ENV_VCUE_GPU_POLICY_PATH, p),
            None => std::env::remove_var(ENV_VCUE_GPU_POLICY_PATH),
        }
        Self {
            _lock: lock,
            prev_res,
            prev_pol,
            prev_tmp,
        }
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

fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(1);
    let d = crate::base_temp_dir().join(format!(
        "vcue_r76_{tag}_{}_{}",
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
    png.extend(chunk(b"IHDR", &ihdr));
    png.extend(chunk(b"IDAT", &zlib));
    png.extend(chunk(b"IEND", &[]));
    png
}

fn enable_live_catalog(ws: &Path) {
    let p = ws.join(vcue_job::MODELS_V1_FILENAME);
    let mut v: Value = if p.is_file() {
        serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap()
    } else {
        serde_json::to_value(vcue_job::ModelCatalog::default()).unwrap()
    };
    v["allow_live_gpu"] = json!(true);
    fs::write(&p, serde_json::to_string_pretty(&v).unwrap()).unwrap();
}

#[derive(Default)]
struct MockState {
    posts: usize,
    done: BTreeSet<String>,
}

struct MockComfyServer {
    url: String,
    state: Arc<Mutex<MockState>>,
    stop: Arc<AtomicBool>,
    join: Option<thread::JoinHandle<()>>,
}

impl MockComfyServer {
    fn start(rgb: [u8; 3]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let state = Arc::new(Mutex::new(MockState::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let st_c = Arc::clone(&state);
        let stop_c = Arc::clone(&stop);
        let png_bytes = minimal_png(rgb);
        let join = thread::spawn(move || {
            let mut next_id = 1u64;
            while !stop_c.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let (method, path, body) = read_http_req(&mut stream);
                        if method == "POST" && path == "/upload/image" {
                            let resp = json!({"name": "uploaded.png", "subfolder": "", "type": "input"});
                            send_json(&mut stream, 200, &resp);
                        } else if method == "POST" && path == "/prompt" {
                            let v: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
                            let pid = v
                                .get("prompt_id")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                                .unwrap_or_else(|| {
                                    let id = format!("mock-{next_id}");
                                    next_id += 1;
                                    id
                                });
                            let mut g = st_c.lock().unwrap();
                            g.posts += 1;
                            g.done.insert(pid.clone());
                            drop(g);
                            // Brief sleep so concurrent GPU 0 / GPU 1 runs genuinely overlap.
                            thread::sleep(Duration::from_millis(80));
                            send_json(&mut stream, 200, &json!({"prompt_id": pid}));
                        } else if method == "GET" && path.starts_with("/queue") {
                            send_json(
                                &mut stream,
                                200,
                                &json!({"queue_running": [], "queue_pending": []}),
                            );
                        } else if method == "GET" && path.starts_with("/history/") {
                            let pid = path.trim_start_matches("/history/").split('?').next().unwrap_or("");
                            let g = st_c.lock().unwrap();
                            if g.done.contains(pid) {
                                let hist = json!({
                                    pid: {
                                        "status": {"completed": true, "status_str": "success"},
                                        "outputs": {
                                            "9": {
                                                "images": [{"filename": "out.png", "subfolder": "", "type": "output"}]
                                            }
                                        }
                                    }
                                });
                                send_json(&mut stream, 200, &hist);
                            } else {
                                send_json(&mut stream, 200, &json!({}));
                            }
                        } else if method == "GET" && path.starts_with("/view") {
                            send_bytes(&mut stream, 200, "image/png", &png_bytes);
                        } else {
                            send_json(&mut stream, 404, &json!({"error": "not found"}));
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            url: format!("http://127.0.0.1:{}", addr.port()),
            state,
            stop,
            join: Some(join),
        }
    }

    fn posts(&self) -> usize {
        self.state.lock().unwrap().posts
    }
}

impl Drop for MockComfyServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn read_http_req(stream: &mut TcpStream) -> (String, String, Vec<u8>) {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        match stream.read(&mut tmp) {
            Ok(0) => return (String::new(), String::new(), Vec::new()),
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            }
            Err(_) => return (String::new(), String::new(), Vec::new()),
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.lines();
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();
    let mut content_len = 0usize;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0);
            }
        }
    }
    while buf.len() < header_end + content_len {
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(_) => break,
        }
    }
    let body = buf[header_end..(header_end + content_len).min(buf.len())].to_vec();
    (method, path, body)
}

fn send_json(stream: &mut TcpStream, code: u16, val: &Value) {
    let bytes = serde_json::to_vec(val).unwrap();
    send_bytes(stream, code, "application/json", &bytes);
}

fn send_bytes(stream: &mut TcpStream, code: u16, ctype: &str, body: &[u8]) {
    let hdr = format!(
        "HTTP/1.1 {code} OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(hdr.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn run_batch_cli(
    ws: &Path,
    jobs_file: &Path,
    cluster_file: &Path,
    node: &str,
    gpu: u32,
    dry_run: bool,
) -> vcue_core::CommandOutcome {
    let args = json!({
        "jobs": jobs_file.display().to_string(),
        "cluster": cluster_file.display().to_string(),
        "node": node,
        "gpu": gpu,
        "retry_delay_ms": 0,
        "pause_ms": 0
    });
    let opts = DispatchOptions {
        root: Some(ws.to_path_buf()),
        dry_run,
        json: true,
    };
    dispatch("render-batch-queue", &args, &opts)
}

fn build_cluster_json(mock0_url: &str, mock1_url: &str) -> Value {
    json!({
        "schema": SCHEMA_CLUSTER,
        "default_node": "ahn-elim",
        "never_gpus": [],
        "nodes": [
            {
                "id": "ahn-elim",
                "host": "192.0.2.90",
                "via": "direct",
                "allow": true,
                "transport": "http",
                "reserved_gpus": [7],
                "probed_vram_gib": 24,
                "hardware_tier": "24gb",
                "gpu_endpoints": {
                    "0": mock0_url,
                    "1": mock1_url
                },
                "gpu_profiles": [
                    { "index": 0, "label": "worker-0", "probed_vram_gib": 24, "hardware_tier": "24gb" },
                    { "index": 1, "label": "worker-1", "probed_vram_gib": 24, "hardware_tier": "24gb" },
                    { "index": 7, "reserved": true, "label": "reserved-llm" }
                ],
                "gpus": [
                    { "index": 0, "name": "GPU0", "vram_gb": 24, "role": "general", "allow": true },
                    { "index": 1, "name": "GPU1", "vram_gb": 24, "role": "general", "allow": true },
                    { "index": 7, "name": "GPU7", "vram_gb": 24, "role": "general", "allow": false }
                ]
            },
            {
                "id": "tunnel-node",
                "host": "remote-workstation",
                "via": "ssh",
                "allow": true,
                "transport": "ssh-tunnel",
                "ssh_host": "tunnel-alias",
                "remote_endpoint": "http://127.0.0.1:8188",
                "local_forward_port": 19200,
                "gpu_profiles": [
                    { "index": 1, "remote_endpoint": "http://127.0.0.1:8189", "local_forward_port": 19201 }
                ],
                "gpus": [
                    { "index": 0, "name": "T0", "vram_gb": 24, "role": "general", "allow": true },
                    { "index": 1, "name": "T1", "vram_gb": 24, "role": "general", "allow": true }
                ]
            },
            {
                "id": "slurm-node",
                "host": "slurm-login",
                "via": "slurm",
                "allow": true,
                "transport": "slurm-srun",
                "slurm_host": "slurm-login",
                "slurm_partition": "gpu",
                "slurm_gres": "gpu:a6000:1",
                "slurm_mem_gb": 64,
                "slurm_cpus": 8,
                "remote_work_dir": "/work/vcue_runs",
                "endpoint": "http://gpu-worker.internal:8188",
                "gpus": [
                    { "index": 0, "name": "A6000", "vram_gb": 48, "role": "general", "allow": true }
                ]
            }
        ]
    })
}

#[test]
fn v4_r76_legacy_cluster_backwards_compat_and_reserved_guard() {
    let legacy_json = json!({
        "schema": SCHEMA_CLUSTER,
        "default_node": "worker-legacy",
        "never_gpus": ["worker-legacy:gpu7"],
        "nodes": [{
            "id": "worker-legacy",
            "host": "127.0.0.1",
            "via": "direct",
            "allow": true,
            "gpus": [
                { "index": 0, "name": "GPU0", "vram_gb": 24, "role": "general", "allow": true, "port": 18200 },
                { "index": 7, "name": "GPU7", "vram_gb": 24, "role": "reserved_llm", "allow": false }
            ]
        }]
    });
    let base: ComputeClusterConfig = serde_json::from_value(legacy_json.clone()).unwrap();
    assert_eq!(base.nodes.len(), 1);
    assert!(base.validate_gpu_allowed("worker-legacy", 0).is_ok());

    let rich: ClusterTransportConfig = serde_json::from_value(legacy_json).unwrap();
    assert_eq!(rich.nodes[0].transport, ClusterTransportKind::Http);
    assert!(rich.nodes[0].reserved_gpus.is_empty());
    assert_eq!(rich.nodes[0].probed_vram_gib, None);
    assert_eq!(rich.nodes[0].hardware_tier, None);
    let resolved = resolve_node_gpu_transport(&rich, "worker-legacy", 0).unwrap();
    assert_eq!(resolved.endpoint, "http://127.0.0.1:18200");
    assert_eq!(resolved.role, GpuRole::General);

    // Forward-compat hardware probe fields round-trip cleanly when present.
    let probed_json = json!({
        "schema": SCHEMA_CLUSTER,
        "default_node": "probe-node",
        "never_gpus": [],
        "nodes": [{
            "id": "probe-node",
            "host": "127.0.0.1",
            "via": "direct",
            "allow": true,
            "probed_vram_gib": 48,
            "hardware_tier": "48gb+",
            "gpu_profiles": [
                { "index": 0, "probed_vram_gib": 48, "hardware_tier": "48gb+" }
            ],
            "gpus": [
                { "index": 0, "name": "GPU0", "vram_gb": 48, "role": "general", "allow": true, "port": 18200 }
            ]
        }]
    });
    let probed_rich: ClusterTransportConfig = serde_json::from_value(probed_json.clone()).unwrap();
    assert_eq!(probed_rich.nodes[0].probed_vram_gib, Some(48));
    assert_eq!(probed_rich.nodes[0].hardware_tier.as_deref(), Some("48gb+"));
    assert_eq!(probed_rich.nodes[0].gpu_profiles[0].probed_vram_gib, Some(48));
    assert_eq!(probed_rich.nodes[0].gpu_profiles[0].hardware_tier.as_deref(), Some("48gb+"));
    let rt: ClusterTransportConfig =
        serde_json::from_str(&serde_json::to_string(&probed_rich).unwrap()).unwrap();
    assert_eq!(rt, probed_rich);
    let _probed_base: ComputeClusterConfig = serde_json::from_value(probed_json).unwrap();

    // reserved_gpus slot with allow=true must fail closed on deserialize for BOTH types.
    let bad_reserved = json!({
        "schema": SCHEMA_CLUSTER,
        "default_node": "ahn-elim",
        "never_gpus": [],
        "nodes": [{
            "id": "ahn-elim",
            "host": "192.0.2.90",
            "via": "direct",
            "allow": true,
            "reserved_gpus": [7],
            "gpus": [
                { "index": 7, "name": "GPU7", "vram_gb": 24, "role": "general", "allow": true }
            ]
        }]
    });
    let err_base = serde_json::from_value::<ComputeClusterConfig>(bad_reserved.clone())
        .unwrap_err()
        .to_string();
    assert!(err_base.contains("ReservedGpuBlocked"), "got: {err_base}");
    let err_rich = serde_json::from_value::<ClusterTransportConfig>(bad_reserved)
        .unwrap_err()
        .to_string();
    assert!(err_rich.contains("ReservedGpuBlocked"), "got: {err_rich}");
}

#[test]
fn v4_r76_independent_node_gpu_locks() {
    let tmp = temp_dir("locks");
    let _env = EnvGuard::set(&tmp, Some("reserved-node:gpu7"), None);

    assert_eq!(canonical_node_gpu_stem("local", 0), "local");
    assert_eq!(canonical_node_gpu_stem("local_a6000", 0), "local");
    assert_eq!(canonical_node_gpu_stem("gpu1", 0), "gpu1");
    assert_eq!(canonical_node_gpu_stem("ahn-elim", 0), "ahn-elim_gpu0");
    assert_eq!(canonical_node_gpu_stem("ahn-elim", 1), "ahn-elim_gpu1");

    assert!(node_gpu_lock_path("local", 0).unwrap().ends_with("g9/local.lock"));
    assert!(node_gpu_lock_path("gpu1", 0).unwrap().ends_with("g9/gpu1.lock"));
    assert!(node_gpu_lock_path("ahn-elim", 0)
        .unwrap()
        .ends_with("g9/ahn-elim_gpu0.lock"));
    assert!(node_gpu_lock_path("ahn-elim", 1)
        .unwrap()
        .ends_with("g9/ahn-elim_gpu1.lock"));

    let lock_g0 = try_acquire_node_gpu_lock("ahn-elim", 0).expect("first GPU 0 lock must succeed");
    let lock_g1 = try_acquire_node_gpu_lock("ahn-elim", 1)
        .expect("GPU 1 lock must succeed while GPU 0 is held");
    let err_dup = try_acquire_node_gpu_lock("ahn-elim", 0)
        .err()
        .expect("second GPU 0 lock must be blocked");
    assert!(
        err_dup.contains("held by another process"),
        "unexpected lock contention error: {err_dup}"
    );
    drop(lock_g0);
    let _lock_g0_again =
        try_acquire_node_gpu_lock("ahn-elim", 0).expect("GPU 0 lock must succeed after drop");
    drop(lock_g1);
}

#[test]
fn v4_r76_all_three_transports_and_concurrent_mock_batch_execution() {
    let base = temp_dir("transports");
    let tmp = base.join("tmp");
    let ws = base.join("ws");
    fs::create_dir_all(&ws).unwrap();
    create_gen09_sample_project(&ws).unwrap();
    enable_live_catalog(&ws);

    let policy_path = base.join("gpu_policy.json");
    fs::write(
        &policy_path,
        serde_json::to_string_pretty(&json!({
            "reserved_gpus": ["ahn-elim:gpu7"],
            "max_batch_jobs": 10
        }))
        .unwrap(),
    )
    .unwrap();
    let _env = EnvGuard::set(&tmp, None, Some(&policy_path));

    let mock0 = MockComfyServer::start([255, 0, 0]);
    let mock1 = MockComfyServer::start([0, 255, 0]);
    let cluster_path = ws.join("vcue_cluster.json");
    fs::write(
        &cluster_path,
        serde_json::to_string_pretty(&build_cluster_json(&mock0.url, &mock1.url)).unwrap(),
    )
    .unwrap();

    // 1. Verify all 3 transports resolve deterministically with zero .sh / Python wrappers.
    let h0 = resolve_node_gpu_transport_from_file(&cluster_path, "ahn-elim", 0).unwrap();
    let h1 = resolve_node_gpu_transport_from_file(&cluster_path, "ahn-elim", 1).unwrap();
    assert_eq!(h0.endpoint, mock0.url);
    assert_eq!(h1.endpoint, mock1.url);
    assert!(matches!(h0.plan, TransportPlan::Http { .. }));
    assert!(matches!(h1.plan, TransportPlan::Http { .. }));

    let t0 = resolve_node_gpu_transport_from_file(&cluster_path, "tunnel-node", 0).unwrap();
    assert_eq!(t0.endpoint, "http://127.0.0.1:19200");
    match t0.plan {
        TransportPlan::SshTunnel {
            ssh_host,
            local_forward_port,
            ssh_args,
            local_url,
            ..
        } => {
            assert_eq!(ssh_host, "tunnel-alias");
            assert_eq!(local_forward_port, 19200);
            assert_eq!(local_url, "http://127.0.0.1:19200");
            assert!(ssh_args.contains(&"-N".to_string()));
            assert!(ssh_args.contains(&"127.0.0.1:19200:127.0.0.1:8188".to_string()));
            assert!(!ssh_args.iter().any(|a| a.ends_with(".sh") || a.ends_with(".py")));
        }
        other => panic!("expected ssh-tunnel plan, got {other:?}"),
    }
    let t1 = resolve_node_gpu_transport_from_file(&cluster_path, "tunnel-node", 1).unwrap();
    assert_eq!(t1.endpoint, "http://127.0.0.1:19201");

    let s0 = resolve_node_gpu_transport_from_file(&cluster_path, "slurm-node", 0).unwrap();
    match s0.plan {
        TransportPlan::SlurmSrun {
            ssh_host,
            srun_args,
            endpoint,
            remote_work_dir,
        } => {
            assert_eq!(ssh_host, "slurm-login");
            assert_eq!(endpoint, "http://gpu-worker.internal:8188");
            assert_eq!(remote_work_dir.as_deref(), Some("/work/vcue_runs"));
            assert_eq!(
                srun_args,
                vec![
                    "srun",
                    "-p",
                    "gpu",
                    "--gres=gpu:a6000:1",
                    "--mem=64G",
                    "--cpus-per-task=8",
                    "--chdir=/work/vcue_runs"
                ]
            );
        }
        other => panic!("expected slurm-srun plan, got {other:?}"),
    }

    // 2. Verify reserved GPU 7 is explicitly blocked in resolver AND CLI --dry-run.
    let res_err = resolve_node_gpu_transport_from_file(&cluster_path, "ahn-elim", 7)
        .err()
        .expect("GPU 7 must be blocked");
    assert!(
        res_err.contains("ReservedGpuBlocked") || res_err.contains("reserved"),
        "unexpected GPU 7 error: {res_err}"
    );

    let seed_png = ws.join("input_seed.png");
    fs::write(&seed_png, minimal_png([10, 20, 30])).unwrap();
    let jobs0 = ws.join("jobs_g0.json");
    let jobs1 = ws.join("jobs_g1.json");
    let mk_job = |out_name: &str, seed: u64| {
        json!([{
            "out": out_name,
            "make": "still",
            "args": {
                "prompt": "test frame",
                "images": ["input_seed.png"],
                "seed": seed,
                "w": 64,
                "h": 64
            }
        }])
    };
    fs::write(&jobs0, serde_json::to_string_pretty(&mk_job("out/g0.png", 101)).unwrap()).unwrap();
    fs::write(&jobs1, serde_json::to_string_pretty(&mk_job("out/g1.png", 202)).unwrap()).unwrap();

    let dry_reserved = run_batch_cli(&ws, &jobs0, &cluster_path, "ahn-elim", 7, true);
    assert!(!dry_reserved.ok, "dry-run on reserved GPU 7 must fail");
    assert!(
        dry_reserved.human_text.to_ascii_lowercase().contains("reserved"),
        "expected reserved error message, got: {}",
        dry_reserved.human_text
    );

    // 3. Dry-run --json reports resolved transport_plan for all 3 transport kinds.
    let dry_http = run_batch_cli(&ws, &jobs0, &cluster_path, "ahn-elim", 0, true);
    assert!(dry_http.ok, "http dry-run failed: {}", dry_http.human_text);
    assert_eq!(dry_http.data["report"]["endpoint"], mock0.url);
    assert_eq!(dry_http.data["report"]["transport_plan"]["kind"], "http");

    let dry_ssh = run_batch_cli(&ws, &jobs0, &cluster_path, "tunnel-node", 0, true);
    assert!(dry_ssh.ok, "ssh-tunnel dry-run failed: {}", dry_ssh.human_text);
    assert_eq!(dry_ssh.data["report"]["endpoint"], "http://127.0.0.1:19200");
    assert_eq!(dry_ssh.data["report"]["transport_plan"]["kind"], "ssh-tunnel");

    let dry_slurm = run_batch_cli(&ws, &jobs0, &cluster_path, "slurm-node", 0, true);
    assert!(dry_slurm.ok, "slurm-srun dry-run failed: {}", dry_slurm.human_text);
    assert_eq!(dry_slurm.data["report"]["transport_plan"]["kind"], "slurm-srun");
    assert_eq!(
        dry_slurm.data["report"]["transport_plan"]["ssh_host"],
        "slurm-login"
    );

    // 4. Concurrent live execution on (ahn-elim, 0) and (ahn-elim, 1) with NO --endpoint flag!
    let ws0 = ws.clone();
    let ws1 = ws.clone();
    let c0 = cluster_path.clone();
    let c1 = cluster_path.clone();
    let j0 = jobs0.clone();
    let j1 = jobs1.clone();
    let t_g0 = thread::spawn(move || run_batch_cli(&ws0, &j0, &c0, "ahn-elim", 0, false));
    let t_g1 = thread::spawn(move || run_batch_cli(&ws1, &j1, &c1, "ahn-elim", 1, false));
    let r0 = t_g0.join().unwrap();
    let r1 = t_g1.join().unwrap();
    assert!(r0.ok, "GPU 0 batch failed: {}", r0.human_text);
    assert!(r1.ok, "GPU 1 batch failed: {}", r1.human_text);

    assert_eq!(mock0.posts(), 1, "mock0 must receive exactly GPU 0 job");
    assert_eq!(mock1.posts(), 1, "mock1 must receive exactly GPU 1 job");
    assert!(ws.join("out/g0.png").is_file());
    assert!(ws.join("out/g1.png").is_file());
    assert!(tmp.join("g9/ahn-elim_gpu0.lock").is_file());
    assert!(tmp.join("g9/ahn-elim_gpu1.lock").is_file());
}
