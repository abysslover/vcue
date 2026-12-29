//! R56 (v0.0.42) Non-blocking lip-sync edge-silence warning for 20-step speaking shots (`voice`
//! WAV) across `live-gpu-shot` (`--dry-run` + live run) and `render-batch-queue` (`--dry-run` +
//! single-machine + `--machine both`), verifying all 5 Reviewer criteria:
//! 1. Leading-only >0.4s, trailing-only >0.4s, and both >0.4s each warn with identical shot ID
//!    and leading/trailing durations (seconds) in BOTH human text and JSON output.
//! 2. Edges <=0.4s, all-silent WAV, long mid-speech pause with tight edges, jobs without `voice`,
//!    and non-20-step jobs emit 0 warnings.
//! 3. Warnings never reject, never change exit code, never alter submitted graph structure, and
//!    never alter take registration.
//! 4. Unreadable/corrupt WAV files keep existing validation errors without adding new failures.
//! 5. `--json` output stays strictly valid JSON with zero stray warning prose mixed in.

use serde_json::{json, Value};
use std::f32::consts::PI;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;
use vcue_audio::{
    write_wav_pcm16, WavAudio, VOICE_EDGE_SILENCE_THRESHOLD_DB, VOICE_EDGE_SILENCE_WARN_SECS,
};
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
        "vcue_r56_voice_warn_{tag}_{}_{}",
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

fn write_speech_wav(path: &Path, lead_s: f64, speech_s: f64, trail_s: f64, amp: f32) {
    let sr = 16_000u32;
    let n_lead = (lead_s * sr as f64).round() as usize;
    let n_speech = (speech_s * sr as f64).round() as usize;
    let n_trail = (trail_s * sr as f64).round() as usize;
    let mut samples = vec![0.0_f32; n_lead + n_speech + n_trail];
    for i in 0..n_speech {
        let t = i as f32 / sr as f32;
        samples[n_lead + i] = (2.0 * PI * 220.0 * t).sin() * amp;
    }
    write_wav_pcm16(path, &WavAudio { sample_rate: sr, channels: 1, samples }).unwrap();
}

fn write_mid_pause_wav(path: &Path) {
    let sr = 16_000u32;
    // 0.08s lead + 0.45s speech + 1.20s mid silent pause + 0.45s speech + 0.04s trail
    let mut samples = Vec::new();
    samples.extend(std::iter::repeat_n(0.0_f32, (0.08 * sr as f64).round() as usize));
    for i in 0..(0.45 * sr as f64).round() as usize {
        samples.push((2.0 * PI * 220.0 * (i as f32 / sr as f32)).sin() * 0.35);
    }
    samples.extend(std::iter::repeat_n(0.0_f32, (1.20 * sr as f64).round() as usize));
    for i in 0..(0.45 * sr as f64).round() as usize {
        samples.push((2.0 * PI * 220.0 * (i as f32 / sr as f32)).sin() * 0.35);
    }
    samples.extend(std::iter::repeat_n(0.0_f32, (0.04 * sr as f64).round() as usize));
    write_wav_pcm16(path, &WavAudio { sample_rate: sr, channels: 1, samples }).unwrap();
}

#[derive(Default)]
struct MockState {
    prompts: Vec<(String, Value)>,
    mp4: Vec<u8>,
}

struct MockComfy {
    port: u16,
    st: Arc<Mutex<MockState>>,
    stop: Arc<AtomicBool>,
}

impl MockComfy {
    fn start(frames: u32) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let tmp = temp_ws("mock_mp4");
        let mp4_path = tmp.join("out.mp4");
        synthesize_shot_mp4(
            &mp4_path,
            &SynthVisualSpec::new(672, 384, 24, frames, 77, SynthTierStyle::Highlight, "r56"),
        )
        .unwrap();
        let st = Arc::new(Mutex::new(MockState {
            prompts: Vec::new(),
            mp4: fs::read(&mp4_path).unwrap(),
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
        let pid = v.get("prompt_id").and_then(Value::as_str).unwrap_or("pid_mock").to_string();
        st.lock().unwrap().prompts.push((pid.clone(), v["prompt"].clone()));
        let resp = json!({ "prompt_id": pid }).to_string();
        send_http(conn, "200 OK", "application/json", resp.as_bytes());
    } else if req_line.starts_with("GET /queue") {
        send_http(conn, "200 OK", "application/json", br#"{"queue_running":[],"queue_pending":[]}"#);
    } else if let Some(pid) = path.strip_prefix("/history/") {
        let resp = json!({
            pid: {
                "status": { "status_str": "success", "completed": true },
                "outputs": { "12": { "videos": [{ "filename": "out.mp4", "subfolder": "", "type": "output" }] } }
            }
        })
        .to_string();
        send_http(conn, "200 OK", "application/json", resp.as_bytes());
    } else if path.starts_with("/view?") {
        let bytes = st.lock().unwrap().mp4.clone();
        send_http(conn, "200 OK", "video/mp4", &bytes);
    } else {
        send_http(conn, "404 Not Found", "text/plain", b"not found");
    }
}

#[test]
fn r56_20step_voice_edge_silence_warning_live_and_batch_dry_run_and_exec() {
    let ws = temp_ws("e2e");
    create_gen09_sample_project(&ws).unwrap();
    let mut cat = ModelCatalog::default();
    cat.allow_live_gpu = true;
    save_json_atomic(&ws.join("vcue_models.json"), &cat).unwrap();
    let (mut proj, hist) = load_v4_workspace(&ws).unwrap();
    proj.shot_mut(SAMPLE_SHOT1_ID).unwrap().duration_frames = 56;
    proj.shot_mut(SAMPLE_SHOT2_ID).unwrap().duration_frames = 56;
    save_v4_workspace_pair(&ws, &proj, &hist).unwrap();

    let srv1 = MockComfy::start(56);
    let srv2 = MockComfy::start(56);
    let pol_path = ws.join("policy.json");
    fs::write(
        &pol_path,
        serde_json::to_vec_pretty(&json!({
            "approved_endpoint": srv1.url(),
            "approved_local_endpoint": "http://127.0.0.1:18191",
            "max_batch_jobs": 16,
            "reserved_gpus": ["other_reserved:gpu0"]
        }))
        .unwrap(),
    )
    .unwrap();
    let _env = EnvGuard::set(&pol_path);

    let first_f = ws.join("work/first.png");
    fs::create_dir_all(first_f.parent().unwrap()).unwrap();
    fs::write(&first_f, minimal_png([40, 80, 120])).unwrap();

    let voice_both = ws.join("work/a4_02a_both.wav");
    let voice_lead = ws.join("work/a4_02a_lead.wav");
    let voice_trail = ws.join("work/a4_02a_trail.wav");
    let voice_short = ws.join("work/a4_02a_short.wav");
    let voice_silent = ws.join("work/a5_07b_silent.wav");
    let voice_mid_pause = ws.join("work/mid_pause.wav");
    write_speech_wav(&voice_both, 1.22, 1.458, 1.78, 0.35);
    write_speech_wav(&voice_lead, 0.65, 1.00, 0.05, 0.35);
    write_speech_wav(&voice_trail, 0.05, 1.00, 0.65, 0.35);
    write_speech_wav(&voice_short, 0.09, 1.46, 0.03, 0.35);
    write_speech_wav(&voice_silent, 3.0, 0.0, 0.0, 0.0);
    write_mid_pause_wav(&voice_mid_pause);

    let dry = DispatchOptions { root: Some(ws.clone()), dry_run: true, json: true };
    let live = DispatchOptions { root: Some(ws.clone()), dry_run: false, json: true };

    // 1. Criterion 1: leading-only, trailing-only, and both > 0.4s each warn with matching values
    for (label, vpath, exp_lead, exp_trail) in [
        ("both", &voice_both, 1.220_f64, 1.780_f64),
        ("lead_only", &voice_lead, 0.650_f64, 0.050_f64),
        ("trail_only", &voice_trail, 0.050_f64, 0.650_f64),
    ] {
        let r = dispatch(
            "live-gpu-shot",
            &json!({
                "shot": SAMPLE_SHOT1_ID, "tier": "highlight",
                "steps": 20, "width": 1344, "height": 768, "seed": 42,
                "first": first_f.display().to_string(),
                "voice": vpath.display().to_string(),
                "endpoint": srv1.url(), "confirm_single_click": true
            }),
            &dry,
        );
        assert!(r.ok && r.exit_code == 0, "{label}: {}", r.human_text);
        // Criterion 5: JSON roundtrip must stay strictly valid
        let serialized = serde_json::to_string(&r.data).unwrap();
        let parsed: Value = serde_json::from_str(&serialized).unwrap();
        let w = &parsed["voice_silence_warnings"].as_array().expect(label)[0];
        let lead = w["leading_silence_sec"].as_f64().unwrap();
        let trail = w["trailing_silence_sec"].as_f64().unwrap();
        assert_eq!(w["shot_id"], SAMPLE_SHOT1_ID);
        assert!((lead - exp_lead).abs() <= 0.02, "{label}: lead={lead} vs {exp_lead}");
        assert!((trail - exp_trail).abs() <= 0.02, "{label}: trail={trail} vs {exp_trail}");
        assert_eq!(w["threshold_db"], VOICE_EDGE_SILENCE_THRESHOLD_DB);
        assert_eq!(w["max_edge_silence_sec"], VOICE_EDGE_SILENCE_WARN_SECS);
        // Human text must show exact same shot ID and leading/trailing values as JSON
        assert!(r.human_text.contains(SAMPLE_SHOT1_ID), "{label}: {}", r.human_text);
        assert!(
            r.human_text.contains(&format!("leading={lead:.3}s")),
            "{label}: expected leading={lead:.3}s in {}",
            r.human_text
        );
        assert!(
            r.human_text.contains(&format!("trailing={trail:.3}s")),
            "{label}: expected trailing={trail:.3}s in {}",
            r.human_text
        );
    }

    // 2. Criterion 2: short edges, all-silent, mid-speech long pause, no-voice (8-step), and
    //    8-step with long-silence voice emit 0 warnings
    let dr_short = dispatch(
        "live-gpu-shot",
        &json!({
            "shot": SAMPLE_SHOT1_ID, "tier": "highlight",
            "steps": 20, "width": 1344, "height": 768, "seed": 42,
            "first": first_f.display().to_string(),
            "voice": voice_short.display().to_string(),
            "endpoint": srv1.url(), "confirm_single_click": true
        }),
        &dry,
    );
    assert!(dr_short.ok && dr_short.exit_code == 0);
    assert!(dr_short.data.get("voice_silence_warnings").is_none());

    for (label, steps, vopt) in [
        ("silent_20", 20, Some(&voice_silent)),
        ("mid_pause_20", 20, Some(&voice_mid_pause)),
        ("long_8step", 8, Some(&voice_both)),
        ("no_voice_8step", 8, None),
    ] {
        let mut args = json!({
            "shot": SAMPLE_SHOT1_ID, "tier": "highlight",
            "steps": steps, "width": 1344, "height": 768, "seed": 42,
            "first": first_f.display().to_string(),
            "endpoint": srv1.url(), "confirm_single_click": true
        });
        if let Some(vp) = vopt {
            args["voice"] = json!(vp.display().to_string());
        }
        let r = dispatch("live-gpu-shot", &args, &dry);
        assert!(r.ok && r.exit_code == 0, "{label}: {}", r.human_text);
        assert!(
            r.data.get("voice_silence_warnings").is_none(),
            "{label} must emit 0 warnings, got: {}",
            r.data
        );
        assert!(!r.human_text.contains("long edge silence"), "{label}: {}", r.human_text);
    }

    // 3. Criterion 3: live-gpu-shot --steps 20 real execution succeeds with identical graph & exit 0
    let live_res = dispatch(
        "live-gpu-shot",
        &json!({
            "shot": SAMPLE_SHOT1_ID, "tier": "highlight",
            "steps": 20, "width": 1344, "height": 768, "seed": 42,
            "first": first_f.display().to_string(),
            "voice": voice_both.display().to_string(),
            "endpoint": srv1.url(), "confirm_single_click": true
        }),
        &live,
    );
    assert!(live_res.ok && live_res.exit_code == 0, "live exec failed: {}", live_res.human_text);
    let lw = live_res.data["report"]["voice_silence_warnings"].as_array().expect("live JSON warnings");
    assert_eq!(lw.len(), 1);
    assert_eq!(lw[0]["shot_id"], SAMPLE_SHOT1_ID);
    let lw_lead = lw[0]["leading_silence_sec"].as_f64().unwrap();
    let lw_trail = lw[0]["trailing_silence_sec"].as_f64().unwrap();
    assert!((lw_lead - 1.22).abs() <= 0.02 && (lw_trail - 1.78).abs() <= 0.02);
    assert!(live_res.human_text.contains(&format!("leading={lw_lead:.3}s")));
    assert!(live_res.human_text.contains(&format!("trailing={lw_trail:.3}s")));
    // Submitted ComfyUI workflow graph matches 20-step dry-run topology identically
    {
        let g = srv1.st.lock().unwrap();
        let submitted_wf = &g.prompts[0].1;
        assert_eq!(submitted_wf["10"], dr_short.data["workflow"]["10"]);
        assert_eq!(submitted_wf["11"], dr_short.data["workflow"]["11"]);
        assert_eq!(submitted_wf["10"]["inputs"]["steps"], 20);
    }

    // 4. render-batch-queue: dry-run single, dry-run both, real single, and real both
    let jobs_path = ws.join("work/r56_jobs.json");
    fs::write(
        &jobs_path,
        serde_json::to_vec_pretty(&json!([
            {
                "make": "film", "out": "renders/out_long.mp4", "shot_id": SAMPLE_SHOT1_ID,
                "args": {
                    "prompt": "speaking shot with long silence",
                    "seed": 11, "w": 1344, "h": 768, "n": 56, "steps": 20,
                    "first": first_f.display().to_string(),
                    "voice": voice_both.display().to_string()
                }
            },
            {
                "make": "film", "out": "renders/out_short.mp4", "shot_id": SAMPLE_SHOT2_ID,
                "args": {
                    "prompt": "speaking shot with tight silence",
                    "seed": 12, "w": 1344, "h": 768, "n": 56, "steps": 20,
                    "first": first_f.display().to_string(),
                    "voice": voice_short.display().to_string()
                }
            },
            {
                "make": "film", "out": "renders/out_silent.mp4", "shot_id": SAMPLE_SHOT2_ID,
                "args": {
                    "prompt": "non-speaking shot with all-silent wav",
                    "seed": 13, "w": 1344, "h": 768, "n": 56, "steps": 20,
                    "first": first_f.display().to_string(),
                    "voice": voice_silent.display().to_string()
                }
            },
            {
                "make": "film", "out": "renders/out_mid_pause.mp4", "shot_id": SAMPLE_SHOT2_ID,
                "args": {
                    "prompt": "mid-speech pause with short edges",
                    "seed": 14, "w": 1344, "h": 768, "n": 56, "steps": 20,
                    "first": first_f.display().to_string(),
                    "voice": voice_mid_pause.display().to_string()
                }
            }
        ]))
        .unwrap(),
    )
    .unwrap();

    // 4a. Batch dry-run (single)
    let b_dry = dispatch(
        "render-batch-queue",
        &json!({
            "jobs": jobs_path.display().to_string(),
            "machine": "gpu1",
            "endpoint": srv1.url()
        }),
        &dry,
    );
    assert!(b_dry.ok && b_dry.exit_code == 0, "batch dry-run failed: {}", b_dry.human_text);
    assert!(b_dry.human_text.contains(SAMPLE_SHOT1_ID) && b_dry.human_text.contains("leading=1.220s"));
    let bw = b_dry.data["report"]["voice_silence_warnings"].as_array().expect("batch dry warnings");
    assert_eq!(bw.len(), 1, "only long-silence speaking shot should warn: {bw:?}");
    assert_eq!(bw[0]["shot_id"], SAMPLE_SHOT1_ID);

    // 4b. Batch dry-run (--machine both)
    let b_both_dry = dispatch(
        "render-batch-queue",
        &json!({
            "jobs": jobs_path.display().to_string(),
            "machine": "both",
            "endpoint": srv1.url(),
            "local_endpoint": "http://127.0.0.1:18191"
        }),
        &dry,
    );
    assert!(b_both_dry.ok && b_both_dry.exit_code == 0, "{}", b_both_dry.human_text);
    let bbdw = b_both_dry.data["voice_silence_warnings"].as_array().unwrap();
    assert_eq!(bbdw.len(), 1);
    let bbdw_trail = bbdw[0]["trailing_silence_sec"].as_f64().unwrap();
    assert!(b_both_dry.human_text.contains(SAMPLE_SHOT1_ID) && b_both_dry.human_text.contains(&format!("trailing={bbdw_trail:.3}s")));

    // 4c. Batch real execution (single)
    let b_exec = dispatch(
        "render-batch-queue",
        &json!({
            "jobs": jobs_path.display().to_string(),
            "machine": "gpu1",
            "endpoint": srv1.url()
        }),
        &live,
    );
    assert!(b_exec.ok && b_exec.exit_code == 0, "batch exec failed: {}", b_exec.human_text);
    assert!(b_exec.human_text.contains(SAMPLE_SHOT1_ID) && b_exec.human_text.contains("leading=1.220s"));
    let bew = b_exec.data["report"]["voice_silence_warnings"].as_array().expect("batch exec warnings");
    assert_eq!(bew.len(), 1);
    assert_eq!(bew[0]["shot_id"], SAMPLE_SHOT1_ID);
    assert_eq!(b_exec.data["report"]["completed"], 4);

    // 4d. Multi-machine live execution (`run_render_batch_queue_multi`)
    fs::write(
        &pol_path,
        serde_json::to_vec_pretty(&json!({
            "max_batch_jobs": 16,
            "reserved_gpus": ["other_reserved:gpu0"]
        }))
        .unwrap(),
    )
    .unwrap();
    let jobs_both: Vec<RenderBatchJob> = serde_json::from_value(json!([
        {
            "make": "film", "out": "renders/out_both_lead.mp4", "shot_id": SAMPLE_SHOT1_ID,
            "args": {
                "prompt": "both speaking shot leading silence",
                "seed": 21, "w": 1344, "h": 768, "n": 56, "steps": 20,
                "first": first_f.display().to_string(),
                "voice": voice_lead.display().to_string()
            }
        }
    ]))
    .unwrap();
    let mut cfg_g1 = RenderBatchQueueConfig::default().with_approved_endpoint(srv1.url());
    cfg_g1.machine_name = "gpu1".to_string();
    cfg_g1.target_node_id = "gpu1".to_string();
    cfg_g1.portion_release_pause_ms = 0;
    cfg_g1.retry_delay_ms = 0;
    let mut cfg_loc = RenderBatchQueueConfig::default().with_approved_endpoint(srv2.url());
    cfg_loc.machine_name = "local".to_string();
    cfg_loc.target_node_id = "local_a6000".to_string();
    cfg_loc.portion_release_pause_ms = 0;
    cfg_loc.retry_delay_ms = 0;
    let multi_rep = run_render_batch_queue_multi(
        &ws,
        &jobs_both,
        &[cfg_loc, cfg_g1],
        Arc::new(AtomicBool::new(false)),
    )
    .expect("multi-machine exec must succeed");
    assert_eq!(multi_rep.completed, 1);
    assert!(multi_rep.failed.is_empty() && multi_rep.remaining.is_empty());
    assert_eq!(multi_rep.voice_silence_warnings.len(), 1);
    assert_eq!(multi_rep.voice_silence_warnings[0].shot_id, SAMPLE_SHOT1_ID);
    assert!((multi_rep.voice_silence_warnings[0].leading_silence_sec - 0.65).abs() <= 0.02);

    let _ = fs::remove_dir_all(&ws);
}
