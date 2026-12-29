//! R53 20-step final video (`minimax_h3_fl2va_pruned_int8_convrot`, no LoRA, euler/simple,
//! shift 12/3, BasicGuider, 1344x768) end-to-end tests across `live-gpu-shot` and
//! `render-batch-queue` using strictly local loopback mock servers (zero real GPU calls).

use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;
use vcue_audio::{write_wav_pcm16, WavAudio};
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
}

impl EnvGuard {
    fn set(policy_path: &Path) -> Self {
        let lock = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let prev_res = std::env::var(ENV_VCUE_RESERVED_GPUS).ok();
        let prev_pol = std::env::var(ENV_VCUE_GPU_POLICY_PATH).ok();
        std::env::remove_var(ENV_VCUE_RESERVED_GPUS);
        std::env::set_var(ENV_VCUE_GPU_POLICY_PATH, policy_path);
        Self { _lock: lock, prev_res, prev_pol }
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
    }
}

fn temp_ws(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(1);
    let d = std::env::temp_dir().join(format!(
        "vcue_r53_20step_{tag}_{}_{}",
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

fn write_wav(path: &Path) {
    let wav = WavAudio { sample_rate: 48_000, channels: 1, samples: vec![0.02; 24_000] };
    write_wav_pcm16(path, &wav).expect("write wav");
}

#[derive(Default)]
struct MockState {
    uploads: usize,
    prompts: Vec<(String, Value)>,
    ready: bool,
    mp4: Vec<u8>,
}

struct MockComfy {
    port: u16,
    st: Arc<Mutex<MockState>>,
    stop: Arc<AtomicBool>,
}

impl MockComfy {
    fn start(frames: u32, ready: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let tmp = temp_ws("mock_mp4");
        let mp4_path = tmp.join("out.mp4");
        synthesize_shot_mp4(
            &mp4_path,
            &SynthVisualSpec::new(672, 384, 24, frames, 77, SynthTierStyle::Highlight, "r53"),
        )
        .unwrap();
        let st = Arc::new(Mutex::new(MockState {
            ready,
            mp4: fs::read(&mp4_path).unwrap(),
            ..Default::default()
        }));
        let _ = fs::remove_dir_all(&tmp);
        let stop = Arc::new(AtomicBool::new(false));
        let (st2, stop2) = (Arc::clone(&st), Arc::clone(&stop));
        thread::spawn(move || {
            while !stop2.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut conn, _)) => {
                        let st = Arc::clone(&st2);
                        thread::spawn(move || handle_http(&mut conn, &st));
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

impl Drop for MockComfy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn send_http(conn: &mut TcpStream, status: &str, ctype: &str, body: &[u8]) {
    let hdr = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = conn.write_all(hdr.as_bytes());
    let _ = conn.write_all(body);
}

fn handle_http(conn: &mut TcpStream, st: &Arc<Mutex<MockState>>) {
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
            k.trim().eq_ignore_ascii_case("content-length").then(|| v.trim().parse().ok()).flatten()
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
    let req_line = h.lines().next().unwrap_or("");
    let path = req_line.split_whitespace().nth(1).unwrap_or("/");

    if req_line.starts_with("POST /upload/image") {
        let mut g = st.lock().unwrap();
        g.uploads += 1;
        let body_s = String::from_utf8_lossy(body);
        let fname = body_s
            .split("filename=\"")
            .nth(1)
            .and_then(|s| s.split('"').next())
            .unwrap_or("uploaded.bin")
            .to_string();
        let resp = json!({ "name": fname, "subfolder": "", "type": "input" }).to_string();
        send_http(conn, "200 OK", "application/json", resp.as_bytes());
    } else if req_line.starts_with("POST /prompt") {
        let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
        let pid = v
            .get("prompt_id")
            .and_then(Value::as_str)
            .unwrap_or("pid_mock")
            .to_string();
        let mut g = st.lock().unwrap();
        g.prompts.push((pid.clone(), v["prompt"].clone()));
        let resp = json!({ "prompt_id": pid }).to_string();
        send_http(conn, "200 OK", "application/json", resp.as_bytes());
    } else if req_line.starts_with("GET /queue") {
        let g = st.lock().unwrap();
        let running: Vec<Value> = if !g.ready {
            g.prompts.iter().map(|(pid, _)| json!([0, pid])).collect()
        } else {
            Vec::new()
        };
        let resp = json!({ "queue_running": running, "queue_pending": [] }).to_string();
        send_http(conn, "200 OK", "application/json", resp.as_bytes());
    } else if let Some(pid) = path.strip_prefix("/history/") {
        let g = st.lock().unwrap();
        let resp = if g.ready {
            if let Some((_, wf)) = g.prompts.iter().find(|(id, _)| id == pid) {
                let is_still = wf.to_string().contains("SaveImage");
                if is_still {
                    json!({
                        pid: {
                            "status": { "status_str": "success", "completed": true },
                            "outputs": { "9": { "images": [{ "filename": "out.png", "subfolder": "", "type": "output" }] } }
                        }
                    })
                    .to_string()
                } else {
                    json!({
                        pid: {
                            "status": { "status_str": "success", "completed": true },
                            "outputs": { "19": { "videos": [{ "filename": "out.mp4", "subfolder": "", "type": "output" }] } }
                        }
                    })
                    .to_string()
                }
            } else {
                "{}".to_string()
            }
        } else {
            "{}".to_string()
        };
        send_http(conn, "200 OK", "application/json", resp.as_bytes());
    } else if path.starts_with("/view") {
        if path.contains("out.png") {
            let png = minimal_png([40, 120, 200]);
            send_http(conn, "200 OK", "image/png", &png);
        } else {
            let mp4 = st.lock().unwrap().mp4.clone();
            send_http(conn, "200 OK", "video/mp4", &mp4);
        }
    } else {
        send_http(conn, "404 Not Found", "text/plain", b"not found");
    }
}

fn setup_workspace(ws: &Path, endpoint: &str, frames: u32) -> (PathBuf, PathBuf, PathBuf, PathBuf, PathBuf, PathBuf, PathBuf) {
    create_gen09_sample_project(ws).expect("sample project");
    let proj_path = ws.join(PROJECT_V4_FILENAME);
    let mut proj = ProjectV4::load(&proj_path).unwrap();
    proj.shot_mut(SAMPLE_SHOT1_ID).unwrap().duration_frames = frames;
    proj.save_atomic(&proj_path).unwrap();

    let mut cat = ModelCatalog::default_pre_gpu();
    cat.allow_live_gpu = true;
    cat.save_atomic(ws.join(MODELS_V1_FILENAME)).unwrap();

    let pol = ws.join("policy.json");
    fs::write(
        &pol,
        json!({
            "reserved_gpus": ["dummy:gpu9"],
            "approved_endpoint": endpoint,
            "max_batch_jobs": 10
        })
        .to_string(),
    )
    .unwrap();

    let prompt_f = ws.join("prompt.txt");
    fs::write(&prompt_f, "Clear warm mountain morning light with gentle wind.").unwrap();
    let first_f = ws.join("first.png");
    fs::write(&first_f, minimal_png([200, 180, 140])).unwrap();
    let last_f = ws.join("last.png");
    fs::write(&last_f, minimal_png([140, 180, 220])).unwrap();
    let ref_f = ws.join("ref0.png");
    fs::write(&ref_f, minimal_png([120, 120, 120])).unwrap();
    let voice_f = ws.join("voice.wav");
    write_wav(&voice_f);
    let guide_f = ws.join("guide.mp4");
    synthesize_shot_mp4(
        &guide_f,
        &SynthVisualSpec::new(672, 384, 24, 22, 5, SynthTierStyle::Draft, "g"),
    )
    .unwrap();
    (pol, prompt_f, first_f, last_f, ref_f, voice_f, guide_f)
}

fn assert_is_20step_final_graph(wf: &Value, expect_last: bool) {
    let nodes = wf.as_object().expect("workflow object");
    assert_eq!(nodes.len(), if expect_last { 18 } else { 17 });
    assert!(nodes.get("2").is_none(), "20-step final graph must omit LoRA node");
    assert_eq!(wf["1"]["inputs"]["unet_name"], FL2VA_UNET);
    assert_eq!(wf["3"]["inputs"]["model"], json!(["1", 0]));
    assert_eq!(wf["3"]["inputs"]["shift_video"], 12.0);
    assert_eq!(wf["3"]["inputs"]["shift_audio"], 3.0);
    assert_eq!(wf["7"]["class_type"], "MiniMaxH3ImageToVideo");
    assert_eq!(wf["7"]["inputs"]["width"], 1344);
    assert_eq!(wf["7"]["inputs"]["height"], 768);
    assert_eq!(wf["7"]["inputs"]["length"], 56);
    assert_eq!(wf["7"]["inputs"]["first_frame"], json!(["50", 0]));
    if expect_last {
        assert_eq!(wf["7"]["inputs"]["last_frame"], json!(["51", 0]));
        assert_eq!(wf["51"]["class_type"], "LoadImage");
    } else {
        assert!(wf["7"]["inputs"].get("last_frame").is_none());
        assert!(nodes.get("51").is_none());
    }
    assert_eq!(wf["97"]["class_type"], "MiniMaxH3AddGuide");
    assert_eq!(wf["97"]["inputs"]["frame_idx"], 0);
    assert_eq!(wf["8"]["class_type"], "BasicGuider");
    assert_eq!(wf["8"]["inputs"]["conditioning"], json!(["97", 0]));
    assert_eq!(wf["9"]["inputs"]["sampler_name"], "euler");
    assert_eq!(wf["10"]["inputs"]["scheduler"], "simple");
    assert_eq!(wf["10"]["inputs"]["steps"], 20);
    assert_eq!(wf["10"]["inputs"]["denoise"], 1.0);
    assert_eq!(wf["14"]["class_type"], "VAEDecodeTiled");
    assert_eq!(wf["14"]["inputs"]["tile_size"], 512);
    assert_eq!(wf["14"]["inputs"]["overlap"], 64);
    assert_eq!(wf["14"]["inputs"]["temporal_size"], 32);
    assert_eq!(wf["14"]["inputs"]["temporal_overlap"], 8);
    assert_eq!(wf["19"]["inputs"]["format"], "auto");
    assert_eq!(wf["19"]["inputs"]["format.codec"], "auto");
}

#[test]
fn live_gpu_shot_and_batch_queue_20step_dry_run_refusals_take_record_and_resume() {
    let srv = MockComfy::start(56, true);
    let ep = srv.url();
    let ws = temp_ws("e2e");
    let (pol, prompt_f, first_f, last_f, ref_f, voice_f, guide_f) = setup_workspace(&ws, &ep, 56);
    let _env = EnvGuard::set(&pol);

    let dry = DispatchOptions { root: Some(ws.clone()), dry_run: true, json: true };
    let live = DispatchOptions { root: Some(ws.clone()), dry_run: false, json: true };

    // 1. live-gpu-shot --steps 20 --width 1344 --height 768 --dry-run (first+voice & first+last+voice)
    let dr_fv = dispatch(
        "live-gpu-shot",
        &json!({
            "shot": SAMPLE_SHOT1_ID, "tier": "highlight", "steps": 20, "width": 1344, "height": 768,
            "prompt_file": prompt_f.display().to_string(), "seed": 2026122988,
            "first": first_f.display().to_string(), "voice": voice_f.display().to_string(),
            "endpoint": ep, "confirm_single_click": true
        }),
        &dry,
    );
    assert!(dr_fv.ok, "20-step dry-run failed: {}", dr_fv.human_text);
    assert_eq!(dr_fv.data["steps"], 20);
    assert_eq!(dr_fv.data["width"], 1344);
    assert_eq!(dr_fv.data["height"], 768);
    assert_is_20step_final_graph(&dr_fv.data["workflow"], false);

    let dr_flv = dispatch(
        "live-gpu-shot",
        &json!({
            "shot": SAMPLE_SHOT1_ID, "tier": "highlight", "steps": 20, "width": 1344, "height": 768,
            "prompt_file": prompt_f.display().to_string(), "seed": 2026122988,
            "first": first_f.display().to_string(), "last": last_f.display().to_string(),
            "voice": voice_f.display().to_string(),
            "endpoint": ep, "confirm_single_click": true
        }),
        &dry,
    );
    assert!(dr_flv.ok, "20-step last dry-run failed: {}", dr_flv.human_text);
    assert_is_20step_final_graph(&dr_flv.data["workflow"], true);

    // 2. All 4 refusal cases on live-gpu-shot BEFORE uploading a single byte
    for (label, extra) in [
        ("with_ref", json!({ "first": first_f.display().to_string(), "voice": voice_f.display().to_string(), "ref": [ref_f.display().to_string()] })),
        ("with_guide", json!({ "first": first_f.display().to_string(), "voice": voice_f.display().to_string(), "guide_video": guide_f.display().to_string() })),
        ("no_first", json!({ "voice": voice_f.display().to_string() })),
        ("no_voice", json!({ "first": first_f.display().to_string() })),
    ] {
        let mut args = json!({
            "shot": SAMPLE_SHOT1_ID, "tier": "highlight", "steps": 20, "width": 1344, "height": 768,
            "prompt_file": prompt_f.display().to_string(), "seed": 1,
            "endpoint": ep, "confirm_single_click": true
        });
        for (k, v) in extra.as_object().unwrap() {
            args.as_object_mut().unwrap().insert(k.clone(), v.clone());
        }
        let r = dispatch("live-gpu-shot", &args, &live);
        assert!(!r.ok, "live-gpu-shot 20-step must refuse {label}");
    }
    assert_eq!(srv.st.lock().unwrap().uploads, 0, "refused 20-step live-gpu-shot must upload 0 files");
    assert_eq!(srv.st.lock().unwrap().prompts.len(), 0);

    // 3. All 4 refusal cases on render-batch-queue BEFORE uploading a single byte
    for (label, job_args) in [
        ("batch_ref", json!({ "prompt": "p", "seed": 1, "w": 1344, "h": 768, "n": 56, "steps": 20, "first": first_f.display().to_string(), "voice": voice_f.display().to_string(), "refs": [ref_f.display().to_string()] })),
        ("batch_guide", json!({ "prompt": "p", "seed": 1, "w": 1344, "h": 768, "n": 56, "steps": 20, "first": first_f.display().to_string(), "voice": voice_f.display().to_string(), "guide": guide_f.display().to_string() })),
        ("batch_no_first", json!({ "prompt": "p", "seed": 1, "w": 1344, "h": 768, "n": 56, "steps": 20, "voice": voice_f.display().to_string() })),
        ("batch_no_voice", json!({ "prompt": "p", "seed": 1, "w": 1344, "h": 768, "n": 56, "steps": 20, "first": first_f.display().to_string() })),
    ] {
        let jf = ws.join(format!("bad_{label}.json"));
        fs::write(&jf, json!([{ "make": "film", "out": "renders/bad.mp4", "args": job_args }]).to_string()).unwrap();
        let r = dispatch(
            "render-batch-queue",
            &json!({ "jobs": jf.display().to_string(), "machine": "gpu1", "endpoint": ep, "confirm_single_click": true }),
            &live,
        );
        assert!(!r.ok, "render-batch-queue 20-step must refuse {label}");
    }
    assert_eq!(srv.st.lock().unwrap().uploads, 0, "refused 20-step batch must upload 0 files");

    // 4. live-gpu-shot 20-step live run + take recipe.steps == Some(20) + resume mismatch check
    srv.st.lock().unwrap().ready = false;
    let timed = dispatch(
        "live-gpu-shot",
        &json!({
            "shot": SAMPLE_SHOT1_ID, "tier": "highlight", "steps": 20, "width": 1344, "height": 768,
            "prompt_file": prompt_f.display().to_string(), "seed": 777,
            "first": first_f.display().to_string(), "voice": voice_f.display().to_string(),
            "endpoint": ep, "max_wait_secs": 1, "confirm_single_click": true
        }),
        &live,
    );
    assert!(!timed.ok, "should time out while mock server not ready");
    let active_json: Value = serde_json::from_str(&fs::read_to_string(ws.join("work/live_gpu_active.json")).unwrap()).unwrap();
    assert_eq!(active_json["steps"], 20, "live_gpu_active.json must record steps=20");

    // Mismatched --steps 8 resume MUST be refused
    srv.st.lock().unwrap().ready = true;
    let bad_resume = dispatch(
        "live-gpu-shot",
        &json!({
            "shot": SAMPLE_SHOT1_ID, "tier": "highlight", "steps": 8, "width": 1344, "height": 768,
            "prompt_file": prompt_f.display().to_string(), "seed": 777,
            "first": first_f.display().to_string(), "voice": voice_f.display().to_string(),
            "endpoint": ep, "confirm_single_click": true
        }),
        &live,
    );
    assert!(!bad_resume.ok && bad_resume.human_text.contains("active steps 20 != requested steps 8"));

    // Matching --steps 20 resume collects output without duplicate POST and keeps project.json 0.0.37-compatible
    let ok_resume = dispatch(
        "live-gpu-shot",
        &json!({
            "shot": SAMPLE_SHOT1_ID, "tier": "highlight", "steps": 20, "width": 1344, "height": 768,
            "prompt_file": prompt_f.display().to_string(), "seed": 777,
            "first": first_f.display().to_string(), "voice": voice_f.display().to_string(),
            "endpoint": ep, "confirm_single_click": true
        }),
        &live,
    );
    assert!(ok_resume.ok, "matching 20-step resume failed: {}", ok_resume.human_text);
    assert_eq!(srv.st.lock().unwrap().prompts.len(), 1, "resume must not duplicate POST /prompt");
    assert_is_20step_final_graph(&srv.st.lock().unwrap().prompts[0].1, false);
    let proj1 = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).unwrap();
    let t1 = proj1.takes.last().unwrap();
    assert!(
        t1.recipe.as_ref().is_some_and(|r| !r.workflow_sha.is_empty()),
        "live-gpu-shot 20-step take must record recipe with workflow_sha"
    );
    assert_project_json_compatible_with_0037(&ws.join(PROJECT_V4_FILENAME), "after live-gpu-shot --steps 20");

    // 5. render-batch-queue 20-step (1344x768, first+last+voice) + resume check + 0.0.37 schema compat
    let batch_jobs_20 = ws.join("batch_20.json");
    let make_batch_json = |steps: u32| {
        json!([{
            "make": "film",
            "out": "renders/final_20.mp4",
            "shot_id": SAMPLE_SHOT1_ID,
            "tier": "highlight",
            "args": {
                "prompt": "Warm hilltop final pass.",
                "seed": 888,
                "w": 1344,
                "h": 768,
                "n": 56,
                "steps": steps,
                "first": first_f.display().to_string(),
                "last": last_f.display().to_string(),
                "voice": voice_f.display().to_string()
            }
        }])
        .to_string()
    };
    fs::write(&batch_jobs_20, make_batch_json(20)).unwrap();

    // Dry-run succeeds
    let b_dry = dispatch(
        "render-batch-queue",
        &json!({ "jobs": batch_jobs_20.display().to_string(), "machine": "gpu1", "endpoint": ep, "confirm_single_click": true }),
        &dry,
    );
    assert!(b_dry.ok, "batch 20-step dry-run failed: {}", b_dry.human_text);

    // Timeout -> checkpoint has steps: 20 -> refuse steps: 8 -> resume steps: 20 -> project.json stays 0.0.37-compatible
    srv.st.lock().unwrap().ready = false;
    let b_timed = dispatch(
        "render-batch-queue",
        &json!({ "jobs": batch_jobs_20.display().to_string(), "machine": "gpu1", "endpoint": ep, "max_wait_secs": 1, "confirm_single_click": true }),
        &live,
    );
    assert!(!b_timed.ok);
    let b_ckpt: Value = serde_json::from_str(&fs::read_to_string(ws.join("work/render_batch_active_gpu1.json")).unwrap()).unwrap();
    assert_eq!(b_ckpt["steps"], 20, "batch checkpoint must record steps=20");

    srv.st.lock().unwrap().ready = true;
    let batch_jobs_8 = ws.join("batch_8.json");
    fs::write(&batch_jobs_8, make_batch_json(8)).unwrap();
    let b_bad = dispatch(
        "render-batch-queue",
        &json!({ "jobs": batch_jobs_8.display().to_string(), "machine": "gpu1", "endpoint": ep, "confirm_single_click": true }),
        &live,
    );
    assert!(!b_bad.ok && b_bad.human_text.contains("steps=20"));

    let b_ok = dispatch(
        "render-batch-queue",
        &json!({ "jobs": batch_jobs_20.display().to_string(), "machine": "gpu1", "endpoint": ep, "confirm_single_click": true }),
        &live,
    );
    assert!(b_ok.ok, "batch 20-step resume failed: {}", b_ok.human_text);
    assert_eq!(srv.st.lock().unwrap().prompts.len(), 2, "batch resume must not duplicate POST /prompt");
    assert_is_20step_final_graph(&srv.st.lock().unwrap().prompts[1].1, true);
    let proj2 = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).unwrap();
    let t2 = proj2.takes.last().unwrap();
    assert!(
        t2.recipe.as_ref().is_some_and(|r| !r.workflow_sha.is_empty()),
        "batch 20-step take must record recipe with workflow_sha"
    );
    assert_project_json_compatible_with_0037(&ws.join(PROJECT_V4_FILENAME), "after render-batch-queue 20-step film");

    // 6. render-batch-queue still job with select: false + select-take CLI must also keep project.json 100% 0.0.37-compatible
    let batch_still = ws.join("batch_still.json");
    fs::write(
        &batch_still,
        json!([{
            "make": "still",
            "out": "renders/still_01.png",
            "shot_id": SAMPLE_SHOT1_ID,
            "select": false,
            "args": {
                "prompt": "Warm hilltop keyframe.",
                "seed": 999,
                "w": 1024,
                "h": 576,
                "images": [first_f.display().to_string()]
            }
        }])
        .to_string(),
    )
    .unwrap();
    let s_ok = dispatch(
        "render-batch-queue",
        &json!({ "jobs": batch_still.display().to_string(), "machine": "gpu1", "endpoint": ep, "confirm_single_click": true }),
        &live,
    );
    assert!(s_ok.ok, "batch still job failed: {}", s_ok.human_text);
    assert_project_json_compatible_with_0037(&ws.join(PROJECT_V4_FILENAME), "after render-batch-queue still select:false");

    let sel_ok = dispatch(
        "select-take",
        &json!({ "shot": SAMPLE_SHOT1_ID, "take": t1.id }),
        &live,
    );
    assert!(sel_ok.ok, "select-take failed: {}", sel_ok.human_text);
    assert_project_json_compatible_with_0037(&ws.join(PROJECT_V4_FILENAME), "after select-take");

    let _ = fs::remove_dir_all(&ws);
}

/// Strictly validates that a saved `project.json` contains ZERO keys that did not exist in
/// VCUE 0.0.37 (`d4138ab`), protecting older `#[serde(deny_unknown_fields)]` binaries (0.0.37,
/// 0.0.34, 0.0.14) and open GUI sessions from failing to load or silently losing edits.
fn assert_project_json_compatible_with_0037(project_path: &Path, label: &str) {
    let raw = fs::read_to_string(project_path).expect("read project.json");
    let root: Value = serde_json::from_str(&raw).expect("parse project.json");

    fn assert_no_steps_key(v: &Value, path: &str, label: &str) {
        match v {
            Value::Object(map) => {
                for (k, child) in map {
                    assert_ne!(k, "steps", "{label}: forbidden key 'steps' at {path}.{k}");
                    assert_no_steps_key(child, &format!("{path}.{k}"), label);
                }
            }
            Value::Array(arr) => {
                for (i, c) in arr.iter().enumerate() {
                    assert_no_steps_key(c, &format!("{path}[{i}]"), label);
                }
            }
            _ => {}
        }
    }

    fn check_keys(v: &Value, allowed: &[&str], path: &str, label: &str) {
        let obj = v.as_object().unwrap_or_else(|| panic!("{label}: expected object at {path}"));
        for key in obj.keys() {
            assert!(
                allowed.contains(&key.as_str()),
                "{label}: unknown key '{key}' at {path} is not in VCUE 0.0.37 schema (allowed: {allowed:?})"
            );
        }
    }

    fn check_file_ref(v: &Value, path: &str, label: &str) {
        check_keys(v, &["path", "sha256"], path, label);
    }

    fn check_recipe(v: &Value, path: &str, label: &str) {
        check_keys(v, &["engine", "workflow_sha", "prompt", "seed", "inputs", "role_inputs"], path, label);
        if let Some(arr) = v.get("inputs").and_then(Value::as_array) {
            for (i, item) in arr.iter().enumerate() {
                check_file_ref(item, &format!("{path}.inputs[{i}]"), label);
            }
        }
        if let Some(arr) = v.get("role_inputs").and_then(Value::as_array) {
            for (i, item) in arr.iter().enumerate() {
                check_keys(item, &["role", "path", "sha256"], &format!("{path}.role_inputs[{i}]"), label);
            }
        }
    }

    assert_no_steps_key(&root, "$", label);
    check_keys(&root, &["schema", "chapter", "lines", "shots", "takes", "repairs", "sheets", "sets"], "$", label);

    let chapter = &root["chapter"];
    check_keys(
        chapter,
        &[
            "schema", "id", "title", "fps", "width", "height", "shot_ids", "bgm_regions",
            "bgm_candidates", "selected_bgm_candidate_id", "script", "bgm_mix", "bgm_dips",
        ],
        "$.chapter",
        label,
    );
    for (i, r) in chapter.get("bgm_regions").and_then(Value::as_array).into_iter().flatten().enumerate() {
        let p = format!("$.chapter.bgm_regions[{i}]");
        check_keys(r, &["id", "audio", "start", "end", "source_in_ms", "source_out_ms", "candidate_id", "gain_db", "duck_db", "fade_in_ms", "fade_out_ms"], &p, label);
        check_file_ref(&r["audio"], &format!("{p}.audio"), label);
        check_keys(&r["start"], &["shot_id", "offset_frames"], &format!("{p}.start"), label);
        check_keys(&r["end"], &["shot_id", "offset_frames"], &format!("{p}.end"), label);
    }
    for (i, c) in chapter.get("bgm_candidates").and_then(Value::as_array).into_iter().flatten().enumerate() {
        let p = format!("$.chapter.bgm_candidates[{i}]");
        check_keys(c, &["id", "label", "audio", "seed", "prompt", "structure", "duration_sec", "recipe"], &p, label);
        check_file_ref(&c["audio"], &format!("{p}.audio"), label);
        if let Some(rec) = c.get("recipe").filter(|v| !v.is_null()) {
            check_recipe(rec, &format!("{p}.recipe"), label);
        }
    }
    for (i, s) in chapter.get("script").and_then(Value::as_array).into_iter().flatten().enumerate() {
        check_keys(s, &["id", "verse", "speaker", "say", "shot_id", "text", "part_label", "act_label", "adapted"], &format!("$.chapter.script[{i}]"), label);
    }
    for (i, l) in root.get("lines").and_then(Value::as_array).into_iter().flatten().enumerate() {
        let p = format!("$.lines[{i}]");
        check_keys(l, &["id", "speaker", "text", "tts_text", "voice_id", "audio", "audio_text_sha256", "subtitle_only"], &p, label);
        if let Some(a) = l.get("audio").filter(|v| !v.is_null()) {
            check_file_ref(a, &format!("{p}.audio"), label);
        }
    }
    for (i, s) in root.get("shots").and_then(Value::as_array).into_iter().flatten().enumerate() {
        let p = format!("$.shots[{i}]");
        check_keys(
            s,
            &[
                "id", "title", "direction", "duration_frames", "lines", "sheet_ids",
                "selected_take_id", "approved_take_id", "quality_tier", "blocking",
                "first_frames", "selected_first_frame_id", "approved_first_frame_id",
                "no_first_frame", "part_label", "act_label",
            ],
            &p,
            label,
        );
        for (j, lr) in s.get("lines").and_then(Value::as_array).into_iter().flatten().enumerate() {
            check_keys(lr, &["line_id", "offset_frames"], &format!("{p}.lines[{j}]"), label);
        }
        for (j, ff) in s.get("first_frames").and_then(Value::as_array).into_iter().flatten().enumerate() {
            let fp = format!("{p}.first_frames[{j}]");
            check_keys(ff, &["id", "image", "recipe"], &fp, label);
            check_file_ref(&ff["image"], &format!("{fp}.image"), label);
            if let Some(rec) = ff.get("recipe").filter(|v| !v.is_null()) {
                check_recipe(rec, &format!("{fp}.recipe"), label);
            }
        }
    }
    let takes = root.get("takes").and_then(Value::as_array).expect("takes array");
    assert!(!takes.is_empty(), "{label}: expected at least one take in project.json");
    for (i, t) in takes.iter().enumerate() {
        let p = format!("$.takes[{i}]");
        check_keys(
            t,
            &[
                "id", "shot_id", "origin", "video", "in_frame", "frame_count",
                "parent_take_id", "repair_id", "recipe", "quality_tier", "first_frame_sha256",
            ],
            &p,
            label,
        );
        check_file_ref(&t["video"], &format!("{p}.video"), label);
        if let Some(rec) = t.get("recipe").filter(|v| !v.is_null()) {
            check_recipe(rec, &format!("{p}.recipe"), label);
        }
    }
    for (i, r) in root.get("repairs").and_then(Value::as_array).into_iter().flatten().enumerate() {
        check_keys(r, &["id", "base_take_id", "defect", "before_frame", "after", "instruction", "candidate_take_ids", "chosen_take_id"], &format!("$.repairs[{i}]"), label);
    }
    for (i, sh) in root.get("sheets").and_then(Value::as_array).into_iter().flatten().enumerate() {
        let p = format!("$.sheets[{i}]");
        check_keys(sh, &["id", "character_id", "age", "display_name", "age_label", "outfit", "views", "forbid", "locked"], &p, label);
        check_keys(&sh["views"], &["face", "front", "left", "right", "back"], &format!("{p}.views"), label);
    }
}
