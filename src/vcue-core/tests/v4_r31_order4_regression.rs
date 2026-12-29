//! R31 regression tests covering all 3 P1 fixes and 6 P2 fixes for Order 4
//! (segmented film assembly, CLI talking-shot workflow, provenance honesty, silent WAV checks,
//! plan validation & path guards, CLI two-part / rain-prompt tools, and rain-streak brightness).

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use vcue_audio::{write_wav_file, WavAudio, WavFormat};
use vcue_core::v4_sample::*;
use vcue_core::*;
use vcue_job::*;
use vcue_model::*;
use vcue_splice::{
    apply_rain_streaks_rgb24, find_ffmpeg_bin, probe_video_info, RainGuideConfig,
    RAIN_GUIDE_PROMPT_LINE,
};

fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

struct EnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev: [(String, Option<String>); 3],
}

impl EnvGuard {
    fn set(reserved: Option<&str>, policy_path: Option<&Path>, tmpdir: Option<&Path>) -> Self {
        let lock = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let prev = [
            (ENV_VCUE_RESERVED_GPUS.into(), std::env::var(ENV_VCUE_RESERVED_GPUS).ok()),
            (ENV_VCUE_GPU_POLICY_PATH.into(), std::env::var(ENV_VCUE_GPU_POLICY_PATH).ok()),
            ("TMPDIR".into(), std::env::var("TMPDIR").ok()),
        ];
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
        Self { _lock: lock, prev }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (k, v) in &self.prev {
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
    let d = base.join(format!("vcue_r31_{tag}_{}_{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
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

fn make_mp4_with_optional_graph(out: &Path, frames: u32, color: &str, graph_json: Option<&str>) {
    if let Some(p) = out.parent() {
        fs::create_dir_all(p).unwrap();
    }
    let ffmpeg = find_ffmpeg_bin().unwrap();
    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-y", "-v", "error", "-f", "lavfi",
        "-i", &format!("color=c={color}:s=64x64:r=24"),
        "-frames:v", &frames.to_string(),
        "-c:v", "libx264", "-pix_fmt", "yuv420p",
    ]);
    if let Some(g) = graph_json {
        cmd.args(["-movflags", "use_metadata_tags", "-metadata", &format!("prompt={g}")]);
    }
    let st = cmd.arg(out).status().expect("ffmpeg mp4");
    assert!(st.success(), "ffmpeg failed for {}", out.display());
}

fn make_speech_wav(out: &Path, total_frames: u32, loud_start: u32, loud_end: u32) {
    let sr = 48_000u32;
    let spf = (sr / 24) as usize;
    let mut samples = vec![0.0f32; (total_frames as usize) * spf];
    for f in loud_start..=loud_end.min(total_frames.saturating_sub(1)) {
        for i in 0..spf {
            let t = (f as usize * spf + i) as f32 / (sr as f32);
            samples[f as usize * spf + i] = 0.25 * (2.0 * std::f32::consts::PI * 440.0 * t).sin();
        }
    }
    if let Some(p) = out.parent() {
        fs::create_dir_all(p).unwrap();
    }
    write_wav_file(out, &WavAudio { sample_rate: sr, channels: 1, samples }, WavFormat::Pcm16).unwrap();
}

fn invoke_cli(args: &[&str]) -> CommandOutcome {
    let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
    vcue_core::commands::run_cli_outcome(&owned)
}

fn setup_ws(tag: &str, shot1_frames: u32) -> (PathBuf, PathBuf) {
    let ws = temp_ws(tag);
    create_gen09_sample_project(&ws).unwrap();
    let (mut proj, hist) = v4_workflow::load_v4_workspace(&ws).unwrap();
    proj.shot_mut(SAMPLE_SHOT1_ID).unwrap().duration_frames = shot1_frames;
    v4_workflow::save_v4_workspace_pair(&ws, &proj, &hist).unwrap();
    let mut cat = ModelCatalog::default_pre_gpu();
    cat.allow_live_gpu = true;
    cat.save_atomic(ws.join(MODELS_V1_FILENAME)).unwrap();
    fs::create_dir_all(ws.join("pose")).unwrap();
    let img = ws.join("pose/closed.png");
    fs::write(&img, minimal_png([40, 80, 120])).unwrap();
    (ws, img)
}

struct FakeComfySegState {
    ws: PathBuf,
    jobs: BTreeMap<String, (Instant, Vec<u8>)>,
    count: usize,
}

struct FakeComfySegServer {
    port: u16,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl FakeComfySegServer {
    fn start(ws: PathBuf) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert_ne!(port, 18191);
        listener.set_nonblocking(true).unwrap();
        let st = Arc::new(Mutex::new(FakeComfySegState { ws, jobs: BTreeMap::new(), count: 0 }));
        let stop = Arc::new(AtomicBool::new(false));
        let (st_t, stop_t) = (Arc::clone(&st), Arc::clone(&stop));
        let handle = thread::spawn(move || {
            while !stop_t.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => handle_seg_http(stream, &st_t),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        });
        Self { port, stop, handle: Some(handle) }
    }
    fn url(&self) -> String { format!("http://127.0.0.1:{}", self.port) }
}

impl Drop for FakeComfySegServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() { let _ = h.join(); }
    }
}

fn read_req(stream: &mut TcpStream) -> Option<(String, String, Vec<u8>)> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let (mut buf, mut tmp, mut he, mut cl) = (Vec::new(), [0u8; 4096], None, 0usize);
    loop {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 { break; }
        buf.extend_from_slice(&tmp[..n]);
        if he.is_none() {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                he = Some(pos + 4);
                for line in String::from_utf8_lossy(&buf[..pos]).lines().skip(1) {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            cl = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
            }
        }
        if let Some(h) = he { if buf.len() >= h + cl { break; } }
    }
    let h = he?;
    let head = String::from_utf8_lossy(&buf[..h - 4]).to_string();
    let mut parts = head.lines().next()?.split_whitespace();
    Some((parts.next()?.to_string(), parts.next()?.to_string(), buf[h..buf.len().min(h + cl)].to_vec()))
}

fn write_resp(stream: &mut TcpStream, code: u16, ctype: &str, body: &[u8]) {
    let head = format!("HTTP/1.1 {code} OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn extract_multipart_filename(body: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(body);
    let idx = text.find("filename=\"")?;
    let rest = &text[idx + "filename=\"".len()..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn handle_seg_http(mut stream: TcpStream, st: &Arc<Mutex<FakeComfySegState>>) {
    let Some((method, target, body)) = read_req(&mut stream) else { return; };
    if method == "POST" && (target == "/upload/image" || target == "/upload/audio") {
        let name = extract_multipart_filename(&body).unwrap_or_else(|| "up.bin".to_string());
        let resp = json!({"name": name, "subfolder": "", "type": "input"}).to_string();
        write_resp(&mut stream, 200, "application/json", resp.as_bytes());
        return;
    }
    if method == "POST" && target == "/prompt" {
        let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let pid = v.get("prompt_id").and_then(Value::as_str).unwrap_or("p1").to_string();
        let graph = v.get("prompt").cloned().unwrap_or(Value::Null);
        let length = graph.as_object().and_then(|m| {
            m.values().find_map(|n| n.get("inputs").and_then(|i| i.get("length")).and_then(Value::as_u64))
        }).unwrap_or(39) as u32;
        let graph_str = graph.to_string();
        let (ws, idx) = {
            let mut g = st.lock().unwrap();
            g.count += 1;
            (g.ws.clone(), g.count)
        };
        let colors = ["red", "green", "blue", "yellow"];
        let tmp_mp4 = ws.join(format!("_fake_srv_{idx}.mp4"));
        make_mp4_with_optional_graph(&tmp_mp4, length, colors[idx % colors.len()], Some(&graph_str));
        let bytes = fs::read(&tmp_mp4).unwrap();
        let _ = fs::remove_file(&tmp_mp4);
        st.lock().unwrap().jobs.insert(pid.clone(), (Instant::now(), bytes));
        write_resp(&mut stream, 200, "application/json", json!({ "prompt_id": pid }).to_string().as_bytes());
        return;
    }
    if method == "GET" && target == "/queue" {
        write_resp(&mut stream, 200, "application/json", br#"{"queue_running":[],"queue_pending":[]}"#);
        return;
    }
    if method == "GET" && target.starts_with("/history/") {
        let pid = target.trim_start_matches("/history/");
        let g = st.lock().unwrap();
        let resp = if g.jobs.contains_key(pid) {
            json!({ pid: {
                "status": { "status_str": "success", "completed": true, "messages": [
                    ["execution_start", {"timestamp": 1000}],
                    ["execution_success", {"timestamp": 1200}]
                ]},
                "outputs": { "19": { "videos": [{"filename": format!("{pid}.mp4"), "subfolder": "", "type": "output"}] } }
            }}).to_string()
        } else { "{}".to_string() };
        write_resp(&mut stream, 200, "application/json", resp.as_bytes());
        return;
    }
    if method == "GET" && target.starts_with("/view") {
        let fname = target.split("filename=").nth(1).unwrap_or("").split('&').next().unwrap_or("");
        let pid = fname.trim_end_matches(".mp4");
        let g = st.lock().unwrap();
        if let Some((_, bytes)) = g.jobs.get(pid) {
            write_resp(&mut stream, 200, "video/mp4", bytes);
            return;
        }
    }
    write_resp(&mut stream, 404, "text/plain", b"not found");
}

#[test]
fn p1_1_cli_talking_shot_voice_to_registered_take_and_manual_speech_frames() {
    let (ws, closed_img) = setup_ws("p1_1_talk", 107);
    let (tmp, pol) = (ws.join("tmp"), ws.join("gpu_policy.json"));
    fs::write(&pol, r#"{"reserved_gpus":["reserved-node:gpu7"],"max_batch_jobs":20}"#).unwrap();
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&pol), Some(&tmp));

    let voice_wav = ws.join("voice_in.wav");
    make_speech_wav(&voice_wav, 107, 30, 62);
    let full_guide = ws.join("full_guide.mp4");
    make_mp4_with_optional_graph(&full_guide, 130, "gray", None);

    let ws_s = ws.display().to_string();
    let v_s = voice_wav.display().to_string();

    // 1. CLI detect-speech with manual --speech-frames 39 override (g5_talk.py a4.02a style)
    let det = invoke_cli(&[
        "assemble-segments", "--root", &ws_s, "--mode", "detect-speech",
        "--voice", &v_s, "--frames", "107", "--speech-frames", "39",
    ]);
    assert!(det.ok, "detect-speech failed: {}", det.human_text);
    let segs_arr = det.data["segments"].as_array().unwrap();
    assert_eq!(segs_arr.len(), 3, "expected [l, a, b]: {segs_arr:?}");
    assert_eq!(segs_arr[1]["label"], "a");
    assert_eq!(segs_arr[1]["render_frames"], 39);

    // 2. Build 3-segment talking plan with SliceSpeechWav + GenerateSilenceWav + guide_slice + FromPreviousSegmentLastUsedFrame
    let plan = json!({
        "shot_id": SAMPLE_SHOT1_ID,
        "target_frames": 107,
        "fps": 24,
        "segments": segs_arr.iter().enumerate().map(|(k, b)| {
            let lbl = b["label"].as_str().unwrap();
            let rf = b["render_frames"].as_u64().unwrap();
            let ts = b["trim_start"].as_u64().unwrap();
            let te = b["trim_end"].as_u64().unwrap();
            let t_start = b["timeline_start"].as_u64().unwrap();
            let first = if k == 0 {
                json!({"kind": "file", "path": closed_img.display().to_string()})
            } else {
                json!({"kind": "from_previous_segment_last_used_frame", "extracted_png": format!("parts/handoff_{k}.png")})
            };
            let voice = if lbl == "a" {
                json!({"kind": "slice_speech_wav", "src_path": v_s, "out_path": "work/talk_a.wav", "slice_start_frame": t_start, "last_loud_frame": 62, "fade_out_ms": 20})
            } else {
                json!({"kind": "generate_silence_wav", "out_path": format!("work/quiet_{lbl}_{rf}f.wav"), "extra_frames": 4})
            };
            json!({
                "label": lbl, "prompt": format!("Talking segment {lbl}."), "seed": 50 + k as u64,
                "render_frames": rf, "first_image": first, "ref_images": [closed_img.display().to_string()],
                "guide_slice": {"src_video": full_guide.display().to_string(), "start_frame": t_start, "out_path": format!("work/guide_{lbl}.mp4")},
                "voice": voice, "trim_start": ts, "trim_end": te, "part_video": format!("parts/talk_{lbl}.mp4")
            })
        }).collect::<Vec<_>>()
    });
    fs::write(ws.join("plan.json"), serde_json::to_string_pretty(&plan).unwrap()).unwrap();

    let srv = FakeComfySegServer::start(ws.clone());
    let ep = srv.url();

    // 3. Wave-by-wave CLI execution: emit-jobs -> render-batch-queue for all 3 segments!
    for wave in 1..=3 {
        let jname = format!("j_{wave}.json");
        let em = invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "emit-jobs", "--plan", "plan.json", "--out-jobs", &jname]);
        assert!(em.ok, "wave {wave} emit-jobs failed: {}", em.human_text);
        assert_eq!(em.data["count"], 1, "wave {wave} should emit exactly 1 runnable segment: {}", em.data);
        assert_eq!(em.data["deferred_segments"].as_array().unwrap().len(), 3 - wave);

        // render-batch-queue --dry-run MUST pass on the emitted jobs (no missing handoff PNG!)
        let dry = invoke_cli(&["render-batch-queue", "--root", &ws_s, "--jobs", &jname, "--endpoint", &ep, "--dry-run"]);
        assert!(dry.ok, "wave {wave} batch dry-run failed: {}", dry.human_text);

        let run = invoke_cli(&["render-batch-queue", "--root", &ws_s, "--jobs", &jname, "--endpoint", &ep, "--pause-ms", "10"]);
        assert!(run.ok, "wave {wave} batch run failed: {}", run.human_text);
    }

    assert!(ws.join("parts/handoff_1.png").is_file(), "handoff_1.png must be auto-extracted");
    assert!(ws.join("parts/handoff_2.png").is_file(), "handoff_2.png must be auto-extracted");
    assert!(ws.join("work/talk_a.wav").is_file(), "talk_a.wav must be auto-sliced");
    assert!(ws.join("work/guide_a.mp4").is_file(), "guide_a.mp4 must be auto-sliced");

    // Final emit-jobs confirms ready_to_stitch == true
    let done_em = invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "emit-jobs", "--plan", "plan.json", "--out-jobs", "j_done.json"]);
    assert!(done_em.ok && done_em.data["count"] == 0 && done_em.data["ready_to_stitch"] == true);

    // 4. CLI stitch + register into ProjectV4 (unapproved, exact 107 frames, all 3 segments verified!)
    let st = invoke_cli(&[
        "assemble-segments", "--root", &ws_s, "--mode", "stitch",
        "--plan", "plan.json", "--out", "stitched_talk.mp4", "--shot", SAMPLE_SHOT1_ID,
    ]);
    assert!(st.ok, "CLI stitch failed: {}", st.human_text);
    assert_eq!(st.data["stitched"]["frame_count"], 107);
    assert_eq!(st.data["registered"]["approved_take_id_unchanged"], true);
    for seg in st.data["stitched"]["provenance"]["segments"].as_array().unwrap() {
        assert_eq!(seg["metadata_verified"], true, "each fake-server segment MP4 graph must verify: {seg}");
    }
}

#[test]
fn p1_2_and_p2_1_provenance_verifies_graph_reuse_missing_inputs_and_frame_count() {
    let (ws, img) = setup_ws("p1_2_prov", 95);
    let ws_s = ws.display().to_string();
    let img_s = img.display().to_string();

    let img_sha = vcue_model::sha256_file(&img).unwrap();
    let img_mg = format!("mg_{}.png", &img_sha[..20]);
    let g44 = json!({
        "50": {"class_type": "LoadImage", "inputs": {"image": img_mg}},
        "51": {"class_type": "LoadImage", "inputs": {"image": img_mg}},
        "7": {"class_type": "MiniMaxH3ReferenceToVideo", "inputs": {"prompt": "Actual prompt 44.", "length": 56}},
        "80": {"class_type": "MiniMaxH3AddGuide", "inputs": {"image": ["50", 0], "frame_idx": 0}},
        "81": {"class_type": "MiniMaxH3AddGuide", "inputs": {"image": ["51", 0], "frame_idx": 55}},
        "11": {"class_type": "RandomNoise", "inputs": {"noise_seed": 44}}
    })
    .to_string();
    let g42 = json!({
        "50": {"class_type": "LoadImage", "inputs": {"image": img_mg}},
        "51": {"class_type": "LoadImage", "inputs": {"image": img_mg}},
        "7": {"class_type": "MiniMaxH3ReferenceToVideo", "inputs": {"prompt": "Original seed 42 prompt.", "length": 56}},
        "80": {"class_type": "MiniMaxH3AddGuide", "inputs": {"image": ["50", 0], "frame_idx": 0}},
        "81": {"class_type": "MiniMaxH3AddGuide", "inputs": {"image": ["51", 0], "frame_idx": 55}},
        "11": {"class_type": "RandomNoise", "inputs": {"noise_seed": 42}}
    })
    .to_string();
    let pa = ws.join("parts/pa.mp4");
    let pb = ws.join("parts/pb.mp4");
    let p_old42 = ws.join("parts/old42.mp4");
    let p_73 = ws.join("parts/p73.mp4");
    let p_notags = ws.join("parts/notags.mp4");
    make_mp4_with_optional_graph(&pa, 56, "red", Some(&g44));
    make_mp4_with_optional_graph(&pb, 56, "blue", Some(&g44));
    make_mp4_with_optional_graph(&p_old42, 56, "green", Some(&g42));
    make_mp4_with_optional_graph(&p_73, 73, "yellow", None);
    make_mp4_with_optional_graph(&p_notags, 56, "white", None);

    let make_plan = |seed_a: u64, prompt_a: &str, pa_p: &str, reuse_a: Option<&str>, first_a: &str| {
        json!({
            "shot_id": SAMPLE_SHOT1_ID, "target_frames": 95, "fps": 24,
            "segments": [
                {"label": "a", "prompt": prompt_a, "seed": seed_a, "render_frames": 56,
                 "first_image": {"kind": "file", "path": first_a}, "last_image": img_s,
                 "voice": {"kind": "none"}, "trim_start": 16, "trim_end": 56,
                 "part_video": pa_p, "reuse_from_video": reuse_a},
                {"label": "b", "prompt": "Actual prompt 44.", "seed": 44, "render_frames": 56,
                 "first_image": {"kind": "file", "path": img_s}, "last_image": img_s,
                 "voice": {"kind": "none"}, "trim_start": 1, "trim_end": 56,
                 "part_video": "parts/pb.mp4"}
            ]
        })
    };

    // (a) Wrong seed (9999 vs 44) or wrong prompt -> REFUSED!
    fs::write(ws.join("p_bad_seed.json"), make_plan(9999, "Actual prompt 44.", "parts/pa.mp4", None, &img_s).to_string()).unwrap();
    assert!(!invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "stitch", "--plan", "p_bad_seed.json", "--out", "o1.mp4"]).ok);

    fs::write(ws.join("p_bad_prompt.json"), make_plan(44, "Lied prompt", "parts/pa.mp4", None, &img_s).to_string()).unwrap();
    assert!(!invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "stitch", "--plan", "p_bad_prompt.json", "--out", "o2.mp4"]).ok);

    // (b) Reused seed 42 MP4 in seed 45 plan -> succeeds & records ORIGINAL seed 42 + ORIGINAL prompt!
    fs::write(ws.join("p_reuse.json"), make_plan(45, "New plan prompt", "parts/old42.mp4", Some("parts/old42.mp4"), &img_s).to_string()).unwrap();
    let r_reuse = invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "stitch", "--plan", "p_reuse.json", "--out", "o_reuse.mp4"]);
    assert!(r_reuse.ok, "reused segment stitch failed: {}", r_reuse.human_text);
    assert_eq!(r_reuse.data["stitched"]["provenance"]["segments"][0]["seed"], 42);
    assert_eq!(r_reuse.data["stitched"]["provenance"]["segments"][0]["prompt"], "Original seed 42 prompt.");
    assert_eq!(r_reuse.data["stitched"]["provenance"]["segments"][0]["metadata_verified"], true);

    // (c) Missing input file -> REFUSED!
    fs::write(ws.join("p_miss.json"), make_plan(44, "Actual prompt 44.", "parts/pa.mp4", None, "gone/first.png").to_string()).unwrap();
    assert!(!invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "stitch", "--plan", "p_miss.json", "--out", "o3.mp4"]).ok);

    // (d) MP4 without embedded graph -> succeeds with metadata_verified=false & explicit unverified note
    fs::write(ws.join("p_notags.json"), make_plan(44, "Actual prompt 44.", "parts/notags.mp4", None, &img_s).to_string()).unwrap();
    let r_unv = invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "stitch", "--plan", "p_notags.json", "--out", "o_unv.mp4"]);
    assert!(r_unv.ok, "untagged MP4 stitch failed: {}", r_unv.human_text);
    assert_eq!(r_unv.data["stitched"]["provenance"]["segments"][0]["metadata_verified"], false);
    assert!(r_unv.data["stitched"]["provenance"]["segments"][0]["verification_note"].as_str().unwrap().contains("unverified"));

    // (e) P2-1: Plan says 56 frames, file has 73 frames -> REFUSED!
    fs::write(ws.join("p_73.json"), make_plan(44, "Actual prompt 44.", "parts/p73.mp4", None, &img_s).to_string()).unwrap();
    assert!(!invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "stitch", "--plan", "p_73.json", "--out", "o4.mp4"]).ok);
}

#[test]
fn p1_3_and_p2_2_to_p2_4_silence_validation_shot_preflight_plan_guards_and_write_paths() {
    let (ws, img) = setup_ws("p1_3_p2", 56);
    let ws_s = ws.display().to_string();
    let img_s = img.display().to_string();

    // P1-3: non-silent WAV at out_path -> REFUSED; wrong-duration silent WAV -> REFUSED; shared different lengths -> REFUSED
    let q_wav = ws.join("work/q.wav");
    make_speech_wav(&q_wav, 56, 5, 30);
    let p_sil = json!({"shot_id": SAMPLE_SHOT1_ID, "target_frames": 56, "segments": [{
        "label": "a", "prompt": "p", "seed": 1, "render_frames": 56,
        "first_image": {"kind": "file", "path": img_s},
        "voice": {"kind": "generate_silence_wav", "out_path": "work/q.wav"},
        "trim_start": 0, "trim_end": 56, "part_video": "parts/a.mp4"
    }]});
    fs::write(ws.join("p_sil.json"), p_sil.to_string()).unwrap();
    assert!(!invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "emit-jobs", "--plan", "p_sil.json", "--out-jobs", "j1.json"]).ok, "speech WAV at silent out_path must fail");

    fs::remove_file(&q_wav).unwrap();
    write_silent_wav(&q_wav, 22, 0, 24).unwrap();
    assert!(!invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "emit-jobs", "--plan", "p_sil.json", "--out-jobs", "j2.json"]).ok, "22f silent WAV for 56f segment must fail");

    let p_two_len = json!({"shot_id": SAMPLE_SHOT1_ID, "target_frames": 213, "segments": [
        {"label": "l", "prompt": "p", "seed": 1, "render_frames": 39, "first_image": {"kind": "file", "path": img_s},
         "voice": {"kind": "generate_silence_wav", "out_path": "work/shared.wav"}, "trim_start": 0, "trim_end": 39, "part_video": "parts/l.mp4"},
        {"label": "b", "prompt": "p", "seed": 1, "render_frames": 175, "first_image": {"kind": "file", "path": img_s},
         "voice": {"kind": "generate_silence_wav", "out_path": "work/shared.wav"}, "trim_start": 1, "trim_end": 175, "part_video": "parts/b.mp4"}
    ]});
    fs::write(ws.join("p_two_len.json"), p_two_len.to_string()).unwrap();
    assert!(!invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "emit-jobs", "--plan", "p_two_len.json", "--out-jobs", "j3.json"]).ok, "conflicting silent lengths on same out_path must fail");

    // P2-2: --shot mismatch, unknown --shot (live + dry-run, leaving NO orphan --out!), duration mismatch
    make_mp4_with_optional_graph(&ws.join("parts/ok56.mp4"), 56, "blue", None);
    let p_ok56 = json!({"shot_id": SAMPLE_SHOT1_ID, "target_frames": 56, "segments": [{
        "label": "a", "prompt": "p", "seed": 1, "render_frames": 56,
        "first_image": {"kind": "file", "path": img_s}, "voice": {"kind": "none"},
        "trim_start": 0, "trim_end": 56, "part_video": "parts/ok56.mp4"
    }]});
    fs::write(ws.join("p_ok56.json"), p_ok56.to_string()).unwrap();
    assert!(!invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "stitch", "--plan", "p_ok56.json", "--out", "no_orphan.mp4", "--shot", "nope"]).ok);
    assert!(!ws.join("no_orphan.mp4").exists(), "failed --shot preflight must not leave orphan --out MP4");
    assert!(!invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "stitch", "--plan", "p_ok56.json", "--out", "no_orphan2.mp4", "--shot", "nope", "--dry-run"]).ok);

    // Duration mismatch: shot2 has different duration than 56
    let p_wrong_dur = json!({"shot_id": SAMPLE_SHOT2_ID, "target_frames": 56, "segments": [{
        "label": "a", "prompt": "p", "seed": 1, "render_frames": 56,
        "first_image": {"kind": "file", "path": img_s}, "voice": {"kind": "none"},
        "trim_start": 0, "trim_end": 56, "part_video": "parts/ok56.mp4"
    }]});
    fs::write(ws.join("p_wdur.json"), p_wrong_dur.to_string()).unwrap();
    assert!(!invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "stitch", "--plan", "p_wdur.json", "--out", "no_orphan3.mp4", "--shot", SAMPLE_SHOT2_ID]).ok);
    assert!(!ws.join("no_orphan3.mp4").exists());

    // P2-3: unknown keys, duplicate seam frame, duplicate part_video, wrong guide length, missing inputs
    let p_unk = json!({"shot_id": "x", "target_frames": 56, "segments": [{"label": "a", "prompt": "p", "seed": 1, "render_frames": 56, "first_image": null, "voice": {"kind": "none"}, "trim_start": 0, "trim_end": 56, "part_video": "parts/x.mp4", "trim_strat": 3}]});
    assert!(serde_json::from_value::<SegmentedFilmPlan>(p_unk).is_err(), "unknown key must be rejected");

    let p_dup_seam = json!({"shot_id": "x", "target_frames": 96, "segments": [
        {"label": "a", "prompt": "p", "seed": 1, "render_frames": 56, "first_image": {"kind": "file", "path": img_s}, "last_image": img_s, "voice": {"kind": "none"}, "trim_start": 16, "trim_end": 56, "part_video": "parts/s1.mp4"},
        {"label": "b", "prompt": "p", "seed": 1, "render_frames": 56, "first_image": {"kind": "file", "path": img_s}, "voice": {"kind": "none"}, "trim_start": 0, "trim_end": 56, "part_video": "parts/s2.mp4"}
    ]});
    assert!(serde_json::from_value::<SegmentedFilmPlan>(p_dup_seam).unwrap().validate().is_err(), "duplicate seam frame must be rejected");

    let p_dup_part = json!({"shot_id": "x", "target_frames": 112, "segments": [
        {"label": "a", "prompt": "p", "seed": 1, "render_frames": 56, "first_image": null, "voice": {"kind": "none"}, "trim_start": 0, "trim_end": 56, "part_video": "parts/same.mp4"},
        {"label": "b", "prompt": "p", "seed": 1, "render_frames": 56, "first_image": null, "voice": {"kind": "none"}, "trim_start": 0, "trim_end": 56, "part_video": "parts/same.mp4"}
    ]});
    assert!(serde_json::from_value::<SegmentedFilmPlan>(p_dup_part).unwrap().validate().is_err(), "duplicate part_video must be rejected");

    make_mp4_with_optional_graph(&ws.join("parts/g73.mp4"), 73, "gray", None);
    let p_g73 = json!({"shot_id": "x", "target_frames": 56, "segments": [{
        "label": "a", "prompt": "p", "seed": 1, "render_frames": 56,
        "first_image": {"kind": "file", "path": img_s}, "guide_video": "parts/g73.mp4",
        "voice": {"kind": "none"}, "trim_start": 0, "trim_end": 56, "part_video": "parts/ga.mp4"
    }]});
    fs::write(ws.join("p_g73.json"), p_g73.to_string()).unwrap();
    assert!(!invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "emit-jobs", "--plan", "p_g73.json", "--out-jobs", "jg.json"]).ok, "73f guide for 56f segment must fail");

    // P2-4: protected write paths in plan (vcue_project.json, vcue_new.json, ../out.wav, media/takes/zz.mp4, vcue_new.mp4, ../side.mp4)
    for bad_wav in ["vcue_project.json", "vcue_new.json", "../out_side.wav"] {
        let p = json!({"shot_id": "x", "target_frames": 56, "segments": [{
            "label": "a", "prompt": "p", "seed": 1, "render_frames": 56,
            "first_image": {"kind": "file", "path": img_s},
            "voice": {"kind": "generate_silence_wav", "out_path": bad_wav},
            "trim_start": 0, "trim_end": 56, "part_video": "parts/safe.mp4"
        }]});
        let pf = ws.join("p_bad_wav.json");
        fs::write(&pf, p.to_string()).unwrap();
        assert!(!invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "emit-jobs", "--plan", "p_bad_wav.json", "--out-jobs", &format!("jw_{}.json", bad_wav.len())]).ok, "must block voice.out_path={bad_wav}");
    }
    for bad_part in ["media/takes/zz.mp4", "vcue_new.mp4", "../side.mp4"] {
        let p = json!({"shot_id": "x", "target_frames": 56, "segments": [{
            "label": "a", "prompt": "p", "seed": 1, "render_frames": 56,
            "first_image": {"kind": "file", "path": img_s}, "voice": {"kind": "none"},
            "trim_start": 0, "trim_end": 56, "part_video": bad_part, "reuse_from_video": "parts/ok56.mp4"
        }]});
        fs::write(ws.join("p_bad_part.json"), p.to_string()).unwrap();
        assert!(!invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "emit-jobs", "--plan", "p_bad_part.json", "--out-jobs", &format!("jp_{}.json", bad_part.len())]).ok, "must block part_video={bad_part}");
    }
    assert!(!ws.join("media/takes/zz.mp4").exists());
    assert!(!ws.join("vcue_new.json").exists());
}

#[test]
fn p2_5_and_p2_6_cli_two_part_rain_prompt_and_rain_streak_brightness() {
    let (ws, img) = setup_ws("p2_5_6", 180);
    let ws_s = ws.display().to_string();
    let img_s = img.display().to_string();

    // P2-5: CLI plan-two-part
    let tp = invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "plan-two-part", "--na", "124", "--nb", "90", "--frames", "180"]);
    assert!(tp.ok, "plan-two-part failed: {}", tp.human_text);
    assert_eq!(tp.data["segments"][0]["trim_start"], 33);
    assert_eq!(tp.data["segments"][0]["trim_end"], 124);
    assert_eq!(tp.data["segments"][1]["trim_start"], 1);
    assert_eq!(tp.data["segments"][1]["trim_end"], 90);

    // P2-5: CLI inject-rain-prompt + SegmentSpec.rain_guide_prompt
    let base_prompt = "subject_definitions:\nNoah.\n\nsummary:\nRain falls.";
    let inj = invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "inject-rain-prompt", "--prompt", base_prompt]);
    assert!(inj.ok && inj.data["prompt"].as_str().unwrap().contains(RAIN_GUIDE_PROMPT_LINE));

    let p_rain = json!({"shot_id": "x", "target_frames": 56, "segments": [{
        "label": "a", "prompt": base_prompt, "seed": 7, "render_frames": 56,
        "first_image": {"kind": "file", "path": img_s}, "rain_guide_prompt": true,
        "voice": {"kind": "none"}, "trim_start": 0, "trim_end": 56, "part_video": "parts/ra.mp4"
    }]});
    fs::write(ws.join("p_rain.json"), p_rain.to_string()).unwrap();
    let em = invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "emit-jobs", "--plan", "p_rain.json", "--out-jobs", "j_rain.json"]);
    assert!(em.ok, "rain_guide_prompt emit failed: {}", em.human_text);
    assert!(em.data["jobs"][0]["args"]["prompt"].as_str().unwrap().contains(RAIN_GUIDE_PROMPT_LINE));

    // P2-6: Verify rain streak luminance matches cv2.LINE_AA (~0.67 mean diff on mid-dark base vs ~0.49 old Wu)
    let cfg = RainGuideConfig { width: 672, height: 384, fps: 24, alpha: 0.28, count: 520, seed: 11 };
    let base_val = 80u8;
    let mut rgb = vec![base_val; 672 * 384 * 3];
    apply_rain_streaks_rgb24(&mut rgb, 1, &cfg).unwrap();
    let mean_diff: f64 = rgb.iter().map(|&v| (v as f64 - base_val as f64).abs()).sum::<f64>() / (rgb.len() as f64);
    assert!(
        mean_diff >= 1.5,
        "rain streaks on flat 80-luma base should reflect cv2.LINE_AA thickness (got mean_diff={mean_diff:.3})"
    );
    let _ = probe_video_info;
}
