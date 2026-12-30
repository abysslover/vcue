//! R54 regression tests (v0.0.37):
//! - P2-a: concurrent unique temp download files (`AtomicU64` + `create_new(true)` + exact ext)
//! - P2-b: persist failure recovers via active checkpoint (single & two-machine, 0 duplicate GPU submits)
//! - Batch `"select": false` (normal & crash-resume, film & still, zero `workflow_sha` drift)
//! - Approval protection (approved selected take / first frame never displaced + Korean note)

use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(unix)]
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::Duration;
use vcue_core::v4_sample::SAMPLE_SHOT1_ID;
#[cfg(unix)]
use vcue_core::run_render_batch_queue_multi;
use vcue_core::{
    create_gen09_sample_project, create_unique_temp_download_file_with_nanos,
    dry_run_render_batch_queue, load_v4_workspace, run_render_batch_queue,
    save_v4_workspace_pair, RenderBatchQueueConfig,
    APPROVED_FIRST_FRAME_SELECTION_KEPT_NOTE, APPROVED_TAKE_SELECTION_KEPT_NOTE,
};
use vcue_job::{LiveGpuTimeouts, RenderBatchJob};

struct EnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_policy: Option<String>,
    prev_tmpdir: Option<String>,
}

impl EnvGuard {
    fn set(policy: &Path, tmpdir: &Path) -> Self {
        let lock = crate::env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let prev_policy = std::env::var("VCUE_GPU_POLICY_PATH").ok();
        let prev_tmpdir = std::env::var("TMPDIR").ok();
        std::env::set_var("VCUE_GPU_POLICY_PATH", policy);
        std::env::set_var("TMPDIR", tmpdir);
        Self { _lock: lock, prev_policy, prev_tmpdir }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.prev_policy {
            Some(v) => std::env::set_var("VCUE_GPU_POLICY_PATH", v),
            None => std::env::remove_var("VCUE_GPU_POLICY_PATH"),
        }
        match &self.prev_tmpdir {
            Some(v) => std::env::set_var("TMPDIR", v),
            None => std::env::remove_var("TMPDIR"),
        }
    }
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

fn minimal_mp4(dir: &Path, frames: u32) -> Vec<u8> {
    let p = dir.join(format!("_r54_synth_{frames}.mp4"));
    let st = Command::new("ffmpeg")
        .args([
            "-y", "-v", "error", "-f", "lavfi", "-i",
            &format!("color=c=0x224466:s=160x96:r=24:d={:.4}", frames as f64 / 24.0),
            "-frames:v", &frames.to_string(),
            "-c:v", "libx264", "-pix_fmt", "yuv420p", "-movflags", "+faststart",
        ])
        .arg(&p)
        .status()
        .expect("run ffmpeg");
    assert!(st.success(), "ffmpeg synth mp4 failed");
    let bytes = fs::read(&p).unwrap();
    let _ = fs::remove_file(&p);
    bytes
}

struct MockServerState {
    submitted_prompts: Vec<String>,
    history: HashMap<String, Value>,
    view_hits: usize,
    png_bytes: Vec<u8>,
    mp4_bytes: Vec<u8>,
    on_view_hit: Option<Arc<dyn Fn(usize) + Send + Sync>>,
}

struct MockComfyServer {
    addr: String,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<MockServerState>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockComfyServer {
    fn start(
        png_bytes: Vec<u8>,
        mp4_bytes: Vec<u8>,
        on_view_hit: Option<Arc<dyn Fn(usize) + Send + Sync>>,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(Mutex::new(MockServerState {
            submitted_prompts: Vec::new(),
            history: HashMap::new(),
            view_hits: 0,
            png_bytes,
            mp4_bytes,
            on_view_hit,
        }));
        let (stop_t, state_t) = (Arc::clone(&stop), Arc::clone(&state));
        let handle = thread::spawn(move || {
            while !stop_t.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                        handle_http(&mut stream, &state_t);
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self { addr, stop, state, handle: Some(handle) }
    }

    fn url(&self) -> String { self.addr.clone() }
    fn submitted_count(&self) -> usize { self.state.lock().unwrap().submitted_prompts.len() }
    #[cfg(unix)]
    fn view_count(&self) -> usize { self.state.lock().unwrap().view_hits }

    fn seed_history_mp4(&self, prompt_id: &str) {
        self.state.lock().unwrap().history.insert(
            prompt_id.to_string(),
            json!({
                "status": { "completed": true, "status_str": "success" },
                "outputs": { "17": { "images": [{ "filename": "out.mp4", "subfolder": "", "type": "output" }] } }
            }),
        );
    }

    fn seed_history_png(&self, prompt_id: &str) {
        self.state.lock().unwrap().history.insert(
            prompt_id.to_string(),
            json!({
                "status": { "completed": true, "status_str": "success" },
                "outputs": { "9": { "images": [{ "filename": "out.png", "subfolder": "", "type": "output" }] } }
            }),
        );
    }
}

impl Drop for MockComfyServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn read_http_req(stream: &mut std::net::TcpStream) -> Option<(String, String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 { return None; }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > 2 * 1024 * 1024 { return None; }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.lines();
    let mut parts = lines.next()?.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut content_len = 0usize;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = buf[header_end..].to_vec();
    while body.len() < content_len {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 { break; }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_len);
    Some((method, path, body))
}

fn write_http_resp(stream: &mut std::net::TcpStream, status: &str, ctype: &str, body: &[u8]) {
    let hdr = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(hdr.as_bytes());
    let _ = stream.write_all(body);
}

fn handle_http(stream: &mut std::net::TcpStream, state: &Arc<Mutex<MockServerState>>) {
    let Some((method, path, body)) = read_http_req(stream) else { return; };
    if method == "POST" && path.starts_with("/upload/") {
        let body_s = String::from_utf8_lossy(&body);
        let fname = body_s
            .split("filename=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .filter(|s| !s.is_empty())
            .unwrap_or("uploaded_ref.png");
        let resp = json!({ "name": fname, "subfolder": "", "type": "input" });
        write_http_resp(stream, "200 OK", "application/json", resp.to_string().as_bytes());
        return;
    }
    if method == "GET" && path == "/queue" {
        write_http_resp(stream, "200 OK", "application/json", br#"{"queue_running":[],"queue_pending":[]}"#);
        return;
    }
    if method == "POST" && path == "/prompt" {
        let v: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
        let pid = v.get("prompt_id").and_then(|x| x.as_str()).map(str::to_string)
            .unwrap_or_else(|| format!("srv_{}", std::process::id()));
        let is_video = v.get("prompt").and_then(|p| p.as_object()).is_some_and(|obj| {
            obj.values().any(|n| n.get("class_type").and_then(|c| c.as_str()).is_some_and(|c| c.contains("Video")))
        });
        let fname = if is_video { "out.mp4" } else { "out.png" };
        {
            let mut g = state.lock().unwrap();
            g.submitted_prompts.push(pid.clone());
            g.history.insert(pid.clone(), json!({
                "status": { "completed": true, "status_str": "success" },
                "outputs": { "10": { "images": [{ "filename": fname, "subfolder": "", "type": "output" }] } }
            }));
        }
        write_http_resp(stream, "200 OK", "application/json", json!({ "prompt_id": pid }).to_string().as_bytes());
        return;
    }
    if method == "GET" && path.starts_with("/history/") {
        let pid = path.trim_start_matches("/history/").split('?').next().unwrap_or("");
        let g = state.lock().unwrap();
        let resp = g.history.get(pid).map(|e| json!({ pid: e })).unwrap_or_else(|| json!({}));
        write_http_resp(stream, "200 OK", "application/json", resp.to_string().as_bytes());
        return;
    }
    if method == "GET" && path.starts_with("/view") {
        let (hit, cb, bytes, ctype) = {
            let mut g = state.lock().unwrap();
            g.view_hits += 1;
            let is_mp4 = path.contains(".mp4");
            let bytes = if is_mp4 { g.mp4_bytes.clone() } else { g.png_bytes.clone() };
            (g.view_hits, g.on_view_hit.clone(), bytes, if is_mp4 { "video/mp4" } else { "image/png" })
        };
        if let Some(f) = cb { f(hit); }
        write_http_resp(stream, "200 OK", ctype, &bytes);
        return;
    }
    write_http_resp(stream, "404 Not Found", "text/plain", b"not found");
}

fn fresh_ws(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
    let base = crate::base_temp_dir().join(format!(
        "vcue_r54_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    let _ = fs::remove_dir_all(&base);
    let (ws, tmp, pol) = (base.join("ws"), base.join("tmp"), base.join("policy.json"));
    fs::create_dir_all(&tmp).unwrap();
    fs::create_dir_all(&ws).unwrap();
    create_gen09_sample_project(&ws).expect("generate v4 sample");
    let (mut p_init, h_init) = load_v4_workspace(&ws).unwrap();
    p_init.shot_mut(SAMPLE_SHOT1_ID).unwrap().duration_frames = 56;
    save_v4_workspace_pair(&ws, &p_init, &h_init).unwrap();
    let mut cat = vcue_job::ModelCatalog::default_pre_gpu();
    cat.allow_live_gpu = true;
    cat.save_atomic(ws.join(vcue_job::MODELS_V1_FILENAME)).unwrap();
    fs::write(&pol, r#"{"reserved_gpus":["reserved:gpu7"],"max_batch_jobs":30}"#).unwrap();
    fs::write(
        ws.join("vcue_cluster.json"),
        json!({
            "schema": vcue_model::SCHEMA_CLUSTER,
            "default_node": "gpu1",
            "nodes": [
                { "id": "local_a6000", "host": "127.0.0.1", "via": "direct", "allow": true,
                  "gpus": [{"index": 0, "name": "RTX A6000", "vram_gb": 48, "role": "general", "allow": true, "port": 18191}] },
                { "id": "gpu1", "host": "127.0.0.1", "via": "ssh_tunnel", "allow": true,
                  "gpus": [{"index": 0, "name": "H100", "vram_gb": 80, "role": "general", "allow": true, "port": 28194}] }
            ],
            "never_gpus": ["reserved:gpu7"]
        }).to_string(),
    ).unwrap();
    (base, ws, pol)
}

fn fast_cfg(machine: &str, node: &str, ep: &str) -> RenderBatchQueueConfig {
    let mut cfg = RenderBatchQueueConfig::default().with_approved_endpoint(ep);
    cfg.machine_name = machine.to_string();
    cfg.target_node_id = node.to_string();
    cfg.portion_budget_secs = 40.0;
    cfg.portion_release_pause_ms = 5;
    cfg.retry_delay_ms = 15;
    cfg.timeouts = LiveGpuTimeouts {
        connect_timeout: Duration::from_secs(2),
        read_timeout: Duration::from_secs(5),
        poll_interval: Duration::from_millis(10),
        max_wait: Duration::from_secs(10),
    };
    cfg
}

#[test]
fn p2a_concurrent_unique_temp_download_files_fixed_timestamp() {
    let (base, ws, _pol) = fresh_ws("p2a_uniq");
    const THREADS: usize = 16;
    const FIXED_NANOS: u128 = 1_798_541_375_285_703_726;
    let barrier = Arc::new(Barrier::new(THREADS));
    let mut handles = Vec::with_capacity(THREADS);
    for idx in 0..THREADS {
        let (ws_c, b) = (ws.clone(), Arc::clone(&barrier));
        handles.push(thread::spawn(move || {
            b.wait();
            let (path, mut f) = create_unique_temp_download_file_with_nanos(&ws_c, "png", FIXED_NANOS)
                .expect("create unique temp file");
            let payload = format!("worker-{idx}");
            f.write_all(payload.as_bytes()).unwrap();
            f.sync_all().unwrap();
            (path, payload)
        }));
    }
    let mut paths = std::collections::BTreeSet::new();
    for h in handles {
        let (path, payload) = h.join().unwrap();
        assert_eq!(path.extension().and_then(|s| s.to_str()), Some("png"));
        assert!(path.is_file());
        assert_eq!(fs::read_to_string(&path).unwrap(), payload);
        assert!(paths.insert(path.clone()), "collision on {}", path.display());
    }
    assert_eq!(paths.len(), THREADS);
    let _ = fs::remove_dir_all(&base);
}

#[cfg(unix)]
#[test]
fn p2b_persist_failure_recovers_from_checkpoint_single_and_two_machines_zero_dup_submits() {
    let (base, ws, pol) = fresh_ws("p2b_persist");
    let tmp = base.join("tmp");
    let _env = EnvGuard::set(&pol, &tmp);

    let png = minimal_png([40, 80, 120]);
    let src = ws.join("pose/src.png");
    fs::create_dir_all(src.parent().unwrap()).unwrap();
    fs::write(&src, &png).unwrap();

    // Part 1: Single-machine queue. Lock `renders/s1` to 0555 so job 1's first persist fails,
    // then restore 0755 on view hit #2 (checkpoint resume). Must complete all 3 jobs with 3 POSTs.
    let dir1 = ws.join("renders/s1");
    fs::create_dir_all(&dir1).unwrap();
    fs::set_permissions(&dir1, fs::Permissions::from_mode(0o555)).unwrap();
    let dir1_cb = dir1.clone();
    let srv1 = MockComfyServer::start(
        png.clone(),
        Vec::new(),
        Some(Arc::new(move |hit| {
            if hit >= 2 {
                let _ = fs::set_permissions(&dir1_cb, fs::Permissions::from_mode(0o755));
            }
        })),
    );
    let jobs1: Vec<RenderBatchJob> = (1..=3u64)
        .map(|i| RenderBatchJob {
            out: format!("renders/s1/j{i}.png"),
            make: "still".into(),
            args: json!({"prompt": format!("single {i}"), "images": [src.display().to_string()], "seed": i}),
            shot_id: None, tier: None, select: true,
        })
        .collect();
    let cfg1 = fast_cfg("gpu1", "gpu1", &srv1.url());
    let rep1 = run_render_batch_queue(&ws, &jobs1, &cfg1, Arc::new(AtomicBool::new(false)));
    let _ = fs::set_permissions(&dir1, fs::Permissions::from_mode(0o755));
    let rep1 = rep1.expect("single-machine queue must recover from persist failure");
    assert_eq!(rep1.completed, 3, "rep1={rep1:?}");
    assert!(rep1.failed.is_empty() && rep1.remaining.is_empty());
    assert_eq!(srv1.submitted_count(), 3, "must NOT re-submit to GPU on persist failure");
    assert!(srv1.view_count() >= 4, "expected >=4 /view calls, got {}", srv1.view_count());
    for i in 1..=3 {
        assert!(ws.join(format!("renders/s1/j{i}.png")).is_file());
    }
    assert!(!ws.join("work/render_batch_active_gpu1.json").exists());

    // Part 2: Two-machine (`local` + `gpu1`) queue. Lock `renders/s2` to 0555 until total /view
    // hits across both servers reaches 3 (so at least one machine fails persist & recovers).
    let dir2 = ws.join("renders/s2");
    fs::create_dir_all(&dir2).unwrap();
    fs::set_permissions(&dir2, fs::Permissions::from_mode(0o555)).unwrap();
    let shared_hits = Arc::new(AtomicUsize::new(0));
    let make_cb = |dir: PathBuf, counter: Arc<AtomicUsize>| -> Arc<dyn Fn(usize) + Send + Sync> {
        Arc::new(move |_| {
            if counter.fetch_add(1, Ordering::SeqCst) + 1 >= 3 {
                let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o755));
            }
        })
    };
    let srv_local = MockComfyServer::start(png.clone(), Vec::new(), Some(make_cb(dir2.clone(), Arc::clone(&shared_hits))));
    let srv_gpu1 = MockComfyServer::start(png.clone(), Vec::new(), Some(make_cb(dir2.clone(), Arc::clone(&shared_hits))));
    let jobs2: Vec<RenderBatchJob> = (1..=6u64)
        .map(|i| RenderBatchJob {
            out: format!("renders/s2/j{i}.png"),
            make: "still".into(),
            args: json!({"prompt": format!("multi {i}"), "images": [src.display().to_string()], "seed": 100 + i}),
            shot_id: None, tier: None, select: true,
        })
        .collect();
    let rep2 = run_render_batch_queue_multi(
        &ws,
        &jobs2,
        &[fast_cfg("local", "local_a6000", &srv_local.url()), fast_cfg("gpu1", "gpu1", &srv_gpu1.url())],
        Arc::new(AtomicBool::new(false)),
    );
    let _ = fs::set_permissions(&dir2, fs::Permissions::from_mode(0o755));
    let rep2 = rep2.expect("two-machine queue must recover from persist failure");
    assert_eq!(rep2.completed, 6, "rep2={rep2:?}");
    assert!(rep2.failed.is_empty() && rep2.remaining.is_empty());
    assert!(rep2.machines.iter().all(|m| m.fatal_error.is_none()), "{:?}", rep2.machines);
    assert_eq!(srv_local.submitted_count() + srv_gpu1.submitted_count(), 6);
    for i in 1..=6 {
        assert!(ws.join(format!("renders/s2/j{i}.png")).is_file());
    }
    assert!(!ws.join("work/render_batch_active_local.json").exists());
    assert!(!ws.join("work/render_batch_active_gpu1.json").exists());

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn select_false_and_approval_protection_for_film_and_still_normal_and_resume() {
    let (base, ws, pol) = fresh_ws("select_approve");
    let tmp = base.join("tmp");
    let _env = EnvGuard::set(&pol, &tmp);

    let (mut proj0, hist0) = load_v4_workspace(&ws).unwrap();
    // Clear any pre-existing approval so `select: false` tests cannot be masked by approval protection.
    {
        let s = proj0.shot_mut(SAMPLE_SHOT1_ID).unwrap();
        s.approved_take_id = None;
        s.approved_first_frame_id = None;
    }
    save_v4_workspace_pair(&ws, &proj0, &hist0).unwrap();
    let shot0 = proj0.shot(SAMPLE_SHOT1_ID).unwrap().clone();
    let orig_take = shot0.selected_take_id.clone().expect("sample selected take");
    let orig_ff = shot0.selected_first_frame_id.clone();
    let orig_takes_count = proj0.takes.len();
    let orig_ff_count = shot0.first_frames.len();
    let shot_frames = shot0.duration_frames;

    let png = minimal_png([70, 90, 110]);
    let mp4 = minimal_mp4(&base, shot_frames);
    let src = ws.join("pose/src.png");
    fs::create_dir_all(src.parent().unwrap()).unwrap();
    fs::write(&src, &png).unwrap();

    let srv = MockComfyServer::start(png.clone(), mp4.clone(), None);
    let cfg = fast_cfg("gpu1", "gpu1", &srv.url());

    // 1. JSON backwards-compat & zero workflow_sha drift when `select: false` vs omitted (`true`)
    let job_omitted: RenderBatchJob = serde_json::from_value(json!({
        "out": "renders/f_nosel.mp4",
        "make": "film",
        "args": {
            "prompt": "quiet valley", "seed": 42, "w": 672, "h": 384, "n": shot_frames,
            "steps": 4, "first": src.display().to_string(), "last": src.display().to_string()
        },
        "shot_id": SAMPLE_SHOT1_ID,
        "tier": "draft"
    })).unwrap();
    assert!(job_omitted.select, "missing `select` must default to true");
    assert!(serde_json::to_value(&job_omitted).unwrap().get("select").is_none());

    let mut job_false = job_omitted.clone();
    job_false.select = false;
    let dry_true = dry_run_render_batch_queue(&ws, &[job_omitted.clone()], &cfg).unwrap();
    let dry_false = dry_run_render_batch_queue(&ws, &[job_false.clone()], &cfg).unwrap();
    assert_eq!(dry_true.items[0].workflow_sha, dry_false.items[0].workflow_sha);

    // 2. Normal batch run with `select: false` (film + still): adds candidates, preserves selection
    let still_false = RenderBatchJob {
        out: "renders/s_nosel.png".into(),
        make: "still".into(),
        args: json!({"prompt": "still nosel", "images": [src.display().to_string()], "seed": 43}),
        shot_id: Some(SAMPLE_SHOT1_ID.into()),
        tier: None,
        select: false,
    };
    let rep_nosel = run_render_batch_queue(&ws, &[job_false.clone(), still_false], &cfg, Arc::new(AtomicBool::new(false))).unwrap();
    assert_eq!(rep_nosel.completed, 2);
    assert!(rep_nosel.notes.is_empty());

    let (proj1, _) = load_v4_workspace(&ws).unwrap();
    let shot1 = proj1.shot(SAMPLE_SHOT1_ID).unwrap();
    assert_eq!(proj1.takes.len(), orig_takes_count + 1);
    assert_eq!(shot1.first_frames.len(), orig_ff_count + 1);
    assert_eq!(shot1.selected_take_id.as_deref(), Some(orig_take.as_str()));
    assert_eq!(shot1.selected_first_frame_id, orig_ff);

    // 3. Crash-resume with `select: false` in active checkpoint (both film & still, both
    //    `submission_confirmed` and `output_written_pending_register`): preserves unapproved
    //    selection & performs 0 new GPU POSTs.
    let mut job_resume_false = job_false.clone();
    job_resume_false.out = "renders/f_resume_nosel.mp4".into();
    let wf_sha = dry_run_render_batch_queue(&ws, &[job_resume_false.clone()], &cfg).unwrap().items[0].workflow_sha.clone().unwrap();
    let ckpt_pid = "resume_pid_nosel";
    srv.seed_history_mp4(ckpt_pid);
    let submits_before_resume = srv.submitted_count();
    let ckpt_path = ws.join("work/render_batch_active_gpu1.json");
    fs::create_dir_all(ckpt_path.parent().unwrap()).unwrap();
    fs::write(&ckpt_path, json!({
        "out": "renders/f_resume_nosel.mp4", "make": "film", "prompt_id": ckpt_pid,
        "endpoint": srv.url(), "workflow_sha": wf_sha, "prompt": "quiet valley",
        "seed": 42, "steps": 4, "inputs": [], "role_inputs": [],
        "shot_id": SAMPLE_SHOT1_ID, "tier": "draft", "select": false,
        "started_at": "2026-12-29T00:00:00Z", "stage": "submission_confirmed"
    }).to_string()).unwrap();
    let rep_res = run_render_batch_queue(&ws, &[job_resume_false], &cfg, Arc::new(AtomicBool::new(false))).unwrap();
    assert_eq!(rep_res.resumed, 1);
    assert_eq!(rep_res.completed, 1);
    assert_eq!(srv.submitted_count(), submits_before_resume);
    let (proj2, _) = load_v4_workspace(&ws).unwrap();
    assert_eq!(proj2.takes.len(), orig_takes_count + 2);
    assert_eq!(proj2.shot(SAMPLE_SHOT1_ID).unwrap().selected_take_id.as_deref(), Some(orig_take.as_str()));

    // 3b. Still crash-resume (`submission_confirmed`, `select: false`)
    let still_resume_false = RenderBatchJob {
        out: "renders/s_resume_nosel.png".into(),
        make: "still".into(),
        args: json!({"prompt": "still resume nosel", "images": [src.display().to_string()], "seed": 44}),
        shot_id: Some(SAMPLE_SHOT1_ID.into()),
        tier: None,
        select: false,
    };
    let still_wf_sha = dry_run_render_batch_queue(&ws, &[still_resume_false.clone()], &cfg).unwrap().items[0].workflow_sha.clone().unwrap();
    let still_pid = "resume_still_pid_nosel";
    srv.seed_history_png(still_pid);
    fs::write(&ckpt_path, json!({
        "out": "renders/s_resume_nosel.png", "make": "still", "prompt_id": still_pid,
        "endpoint": srv.url(), "workflow_sha": still_wf_sha, "prompt": "still resume nosel",
        "seed": 44, "inputs": [], "role_inputs": [],
        "shot_id": SAMPLE_SHOT1_ID, "tier": null, "select": false,
        "started_at": "2026-12-29T00:00:00Z", "stage": "submission_confirmed"
    }).to_string()).unwrap();
    let rep_sres = run_render_batch_queue(&ws, &[still_resume_false], &cfg, Arc::new(AtomicBool::new(false))).unwrap();
    assert_eq!(rep_sres.resumed, 1);
    assert_eq!(rep_sres.completed, 1);
    assert_eq!(srv.submitted_count(), submits_before_resume);
    let (proj2b, _) = load_v4_workspace(&ws).unwrap();
    let shot2b = proj2b.shot(SAMPLE_SHOT1_ID).unwrap();
    assert_eq!(shot2b.first_frames.len(), orig_ff_count + 2);
    assert_eq!(shot2b.selected_first_frame_id, orig_ff);

    // 3c. Still pending-register resume (`output_written_pending_register`, `select: false`)
    let still_pending_false = RenderBatchJob {
        out: "renders/s_pending_nosel.png".into(),
        make: "still".into(),
        args: json!({"prompt": "still pending nosel", "images": [src.display().to_string()], "seed": 45}),
        shot_id: Some(SAMPLE_SHOT1_ID.into()),
        tier: None,
        select: false,
    };
    let pending_wf_sha = dry_run_render_batch_queue(&ws, &[still_pending_false.clone()], &cfg).unwrap().items[0].workflow_sha.clone().unwrap();
    let pending_out = ws.join("renders/s_pending_nosel.png");
    fs::create_dir_all(pending_out.parent().unwrap()).unwrap();
    fs::write(&pending_out, &png).unwrap();
    fs::write(&ckpt_path, json!({
        "out": "renders/s_pending_nosel.png", "make": "still", "prompt_id": "pending_still_pid",
        "endpoint": srv.url(), "workflow_sha": pending_wf_sha, "prompt": "still pending nosel",
        "seed": 45, "inputs": [], "role_inputs": [],
        "shot_id": SAMPLE_SHOT1_ID, "tier": null, "select": false,
        "started_at": "2026-12-29T00:00:00Z", "stage": "output_written_pending_register"
    }).to_string()).unwrap();
    let rep_spres = run_render_batch_queue(&ws, &[still_pending_false], &cfg, Arc::new(AtomicBool::new(false))).unwrap();
    assert_eq!(rep_spres.resumed, 1);
    assert_eq!(rep_spres.completed, 1);
    assert_eq!(srv.submitted_count(), submits_before_resume);
    let (proj2c, _) = load_v4_workspace(&ws).unwrap();
    let shot2c = proj2c.shot(SAMPLE_SHOT1_ID).unwrap();
    assert_eq!(shot2c.first_frames.len(), orig_ff_count + 3);
    assert_eq!(shot2c.selected_first_frame_id, orig_ff);

    // 4. Approval protection (default `select: true`): approved take & first frame stay selected + note
    let (mut proj_app, hist_app) = load_v4_workspace(&ws).unwrap();
    let approved_ff_id = {
        let s = proj_app.shot_mut(SAMPLE_SHOT1_ID).unwrap();
        let ff_id = s.selected_first_frame_id.clone()
            .or_else(|| s.first_frames.first().map(|c| c.id.clone()))
            .expect("has first frame candidate");
        s.selected_first_frame_id = Some(ff_id.clone());
        s.approved_first_frame_id = Some(ff_id.clone());
        s.approved_take_id = Some(orig_take.clone());
        ff_id
    };
    save_v4_workspace_pair(&ws, &proj_app, &hist_app).unwrap();

    let film_default = RenderBatchJob {
        out: "renders/f_approved_guard.mp4".into(),
        make: "film".into(),
        args: json!({
            "prompt": "new film seed", "seed": 77, "w": 672, "h": 384, "n": shot_frames,
            "steps": 4, "first": src.display().to_string(), "last": src.display().to_string()
        }),
        shot_id: Some(SAMPLE_SHOT1_ID.into()),
        tier: Some("draft".into()),
        select: true,
    };
    let still_default = RenderBatchJob {
        out: "renders/s_approved_guard.png".into(),
        make: "still".into(),
        args: json!({"prompt": "new still seed", "images": [src.display().to_string()], "seed": 78}),
        shot_id: Some(SAMPLE_SHOT1_ID.into()),
        tier: None,
        select: true,
    };
    let rep_app = run_render_batch_queue(&ws, &[film_default, still_default], &cfg, Arc::new(AtomicBool::new(false))).unwrap();
    assert_eq!(rep_app.completed, 2);
    assert!(rep_app.notes.iter().any(|n| n.contains(APPROVED_TAKE_SELECTION_KEPT_NOTE)), "{:?}", rep_app.notes);
    assert!(rep_app.notes.iter().any(|n| n.contains(APPROVED_FIRST_FRAME_SELECTION_KEPT_NOTE)), "{:?}", rep_app.notes);

    let (proj3, _) = load_v4_workspace(&ws).unwrap();
    let shot3 = proj3.shot(SAMPLE_SHOT1_ID).unwrap();
    assert_eq!(proj3.takes.len(), orig_takes_count + 3);
    assert_eq!(shot3.selected_take_id.as_deref(), Some(orig_take.as_str()));
    assert_eq!(shot3.approved_take_id.as_deref(), Some(orig_take.as_str()));
    assert_eq!(shot3.selected_first_frame_id.as_deref(), Some(approved_ff_id.as_str()));
    assert_eq!(shot3.approved_first_frame_id.as_deref(), Some(approved_ff_id.as_str()));

    let _ = fs::remove_dir_all(&base);
}
