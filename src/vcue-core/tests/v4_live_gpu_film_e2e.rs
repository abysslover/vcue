//! End-to-end fake ComfyUI server tests for Order 1 (`film_graph_builder` + `live-gpu-shot`).
//!
//! Covers:
//! - Full H3 film inputs (`--prompt-file`, `--seed`, `--first`, `--last`, `--ref` xN,
//!   `--guide-video`, `--voice`, `--node`, `--gpu`)
//! - Upload counts (including deduplication), strictly 1 `/prompt`, recipe inputs + sha256,
//!   shot title/direction untouched, never auto-approved
//! - `--dry-run` graph compilation & output without any HTTP traffic
//! - Every pre-submission refusal condition (missing file, wrong format, empty prompt,
//!   non `5 + 17k` frame count, >5 refs, `vcue_cluster.json` `allow: false`, empty `{{guidance_image}}`,
//!   unsubstituted `{{`, `:18191`, `gen_08`)
//! - Server offline (TCP connect refused) and poll timeout followed by resume without duplicate POST.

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
    prev_tmp: Option<String>,
}

impl EnvGuard {
    fn set(reserved: Option<&str>, policy_path: Option<&Path>) -> Self {
        let lock = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let prev_res = std::env::var(ENV_VCUE_RESERVED_GPUS).ok();
        let prev_pol = std::env::var(ENV_VCUE_GPU_POLICY_PATH).ok();
        let prev_tmp = std::env::var("TMPDIR").ok();
        let td = std::env::temp_dir().join(format!("vcue_t_film_{}", std::process::id()));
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
        Self { _lock: lock, prev_res, prev_pol, prev_tmp }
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

fn temp_ws(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(1);
    let d = std::env::temp_dir().join(format!(
        "vcue_film_e2e_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn minimal_png(rgb: [u8; 3]) -> Vec<u8> {
    // Valid 1x1 RGB PNG built with pure std zlib-stored block (no external crate needed)
    let mut raw_scanline = vec![0u8, rgb[0], rgb[1], rgb[2]];
    let mut zlib = Vec::new();
    zlib.push(0x78);
    zlib.push(0x01);
    zlib.push(0x01); // final stored block
    let len = raw_scanline.len() as u16;
    zlib.extend_from_slice(&len.to_le_bytes());
    zlib.extend_from_slice(&(!len).to_le_bytes());
    zlib.append(&mut raw_scanline);
    // Adler32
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
    png.extend_from_slice(&chunk(b"IHDR", &ihdr));
    png.extend_from_slice(&chunk(b"IDAT", &zlib));
    png.extend_from_slice(&chunk(b"IEND", &[]));
    png
}

#[derive(Default)]
struct FilmServerState {
    uploads: Vec<String>,
    prompts: Vec<Value>,
    ready: bool,
    running: Vec<String>,
    mp4: Vec<u8>,
}

struct FakeFilmComfyServer {
    port: u16,
    st: Arc<Mutex<FilmServerState>>,
    stop: Arc<AtomicBool>,
}

impl FakeFilmComfyServer {
    fn start(frames: u32, ready: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert_ne!(port, 18191);
        listener.set_nonblocking(true).unwrap();

        let tmp = temp_ws("srv_mp4");
        let mp4_path = tmp.join("out.mp4");
        synthesize_shot_mp4(
            &mp4_path,
            &SynthVisualSpec::new(
                672,
                384,
                24,
                frames,
                31,
                SynthTierStyle::Draft,
                "film_e2e".to_string(),
            ),
        )
        .unwrap();
        let st = Arc::new(Mutex::new(FilmServerState {
            ready,
            mp4: fs::read(&mp4_path).unwrap(),
            ..Default::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (st2, stop2) = (Arc::clone(&st), Arc::clone(&stop));

        thread::spawn(move || {
            while !stop2.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut conn, _)) => {
                        let st = Arc::clone(&st2);
                        thread::spawn(move || handle_conn(&mut conn, &st));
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

impl Drop for FakeFilmComfyServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn handle_conn(conn: &mut TcpStream, st: &Arc<Mutex<FilmServerState>>) {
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
            k.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse().ok())
                .flatten()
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
    let line = h.lines().next().unwrap_or("");
    let send = |s: &mut TcpStream, code: u16, ct: &str, b: &[u8]| {
        let _ = s.write_all(
            format!(
                "HTTP/1.1 {code} OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                b.len()
            )
            .as_bytes(),
        );
        let _ = s.write_all(b);
    };

    if line.starts_with("POST /upload/image") {
        let body_str = String::from_utf8_lossy(body);
        let fname = body_str
            .split("filename=\"")
            .nth(1)
            .and_then(|s| s.split('"').next())
            .unwrap_or("uploaded.bin")
            .to_string();
        st.lock().unwrap().uploads.push(fname.clone());
        let resp = json!({ "name": fname, "subfolder": "", "type": "input" }).to_string();
        send(conn, 200, "application/json", resp.as_bytes());
    } else if line.starts_with("POST /prompt") {
        let v: Value = serde_json::from_slice(body).unwrap_or(json!({}));
        let pid = v["prompt_id"].as_str().unwrap_or("srv_pid").to_string();
        let mut g = st.lock().unwrap();
        g.prompts.push(v);
        if !g.ready && !g.running.contains(&pid) {
            g.running.push(pid.clone());
        }
        let resp = json!({ "prompt_id": pid }).to_string();
        send(conn, 200, "application/json", resp.as_bytes());
    } else if line.starts_with("GET /queue") {
        let g = st.lock().unwrap();
        let running: Vec<Value> = g.running.iter().map(|id| json!([0, id])).collect();
        let resp = json!({ "queue_running": running, "queue_pending": [] }).to_string();
        send(conn, 200, "application/json", resp.as_bytes());
    } else if line.starts_with("GET /history/") {
        let id = line
            .split_whitespace()
            .nth(1)
            .unwrap_or("")
            .trim_start_matches("/history/");
        let g = st.lock().unwrap();
        if g.ready {
            let resp = json!({
                &*id: {
                    "status": { "status_str": "success", "completed": true, "messages": [["execution_start", {"prompt_id": &*id, "timestamp": 1_735_400_000_000u64}], ["execution_success", {"prompt_id": &*id, "timestamp": 1_735_400_019_250u64}]] },
                    "outputs": {
                        "19": {
                            "videos": [{ "filename": "mg_film_00001.mp4", "subfolder": "", "type": "output" }]
                        }
                    }
                }
            })
            .to_string();
            send(conn, 200, "application/json", resp.as_bytes());
        } else {
            send(conn, 200, "application/json", b"{}");
        }
    } else if line.starts_with("GET /view") {
        let mp4 = st.lock().unwrap().mp4.clone();
        send(conn, 200, "video/mp4", &mp4);
    } else {
        send(conn, 404, "application/json", b"{}");
    }
}

fn setup_h3_workspace(tag: &str, shot_frames: u32, gpu1_allow: bool) -> (PathBuf, PathBuf) {
    let ws = temp_ws(tag);
    create_gen09_sample_project(&ws).unwrap();

    // Update shot1 duration to requested frames (e.g. 90 = 5 + 17*5)
    let (mut proj, hist) = load_v4_workspace(&ws).unwrap();
    proj.shot_mut(SAMPLE_SHOT1_ID).unwrap().duration_frames = shot_frames;
    save_v4_workspace_pair(&ws, &proj, &hist).unwrap();

    // Configure VideoShot draft profile to 672x384, 4 steps, allow_live_gpu=true
    let mut cat = ModelCatalog::default_pre_gpu();
    cat.allow_live_gpu = true;
    let prof = cat
        .profile_mut(ModelStage::VideoShot, QualityTier::Draft)
        .unwrap();
    prof.width = 672;
    prof.height = 384;
    prof.steps = 4;
    cat.save_atomic(ws.join(MODELS_V1_FILENAME)).unwrap();

    // Write vcue_cluster.json with gpu1 allow toggle + reserved-llm:gpu7 blocked
    let cluster_json = json!({
        "schema": SCHEMA_CLUSTER,
        "default_node": "gpu1",
        "nodes": [
            {
                "id": "gpu1",
                "host": "127.0.0.1",
                "via": "ssh_tunnel",
                "allow": gpu1_allow,
                "why_not": if gpu1_allow { Value::Null } else { json!("2026-12-27 draining") },
                "gpus": [
                    { "index": 0, "name": "H100", "vram_gb": 80, "role": "general", "allow": gpu1_allow, "port": 28194 }
                ]
            }
        ],
        "never_gpus": ["reserved-llm:gpu7"]
    });
    fs::write(
        ws.join("vcue_cluster.json"),
        serde_json::to_string_pretty(&cluster_json).unwrap(),
    )
    .unwrap();

    let missing_policy = ws.join("no_policy.json");
    (ws, missing_policy)
}

#[test]
fn live_gpu_shot_film_builder_e2e_uploads_recipe_dry_run_and_title_preservation() {
    let (ws, missing_policy) = setup_h3_workspace("full_ok", 90, true);
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&missing_policy));

    // Create synthetic inputs (distinct first, last, 2 refs where ref0 == first to verify dedup, guide mp4, voice wav, prompt file)
    let first_p = ws.join("inputs/first.png");
    let last_p = ws.join("inputs/last.png");
    let ref_b_p = ws.join("inputs/ref_b.png");
    let guide_p = ws.join("inputs/guide.mp4");
    let voice_p = ws.join("inputs/voice.wav");
    let prompt_p = ws.join("inputs/shot_prompt.txt");
    fs::create_dir_all(ws.join("inputs")).unwrap();
    fs::write(&first_p, minimal_png([20, 40, 60])).unwrap();
    fs::write(&last_p, minimal_png([80, 100, 120])).unwrap();
    fs::write(&ref_b_p, minimal_png([140, 160, 180])).unwrap();
    synthesize_shot_mp4(
        &guide_p,
        &SynthVisualSpec::new(336, 192, 24, 90, 5, SynthTierStyle::Draft, "guide"),
    )
    .unwrap();
    write_wav_pcm16(
        &voice_p,
        &WavAudio {
            sample_rate: 24000,
            channels: 1,
            samples: vec![0.0; 24000],
        },
    )
    .unwrap();
    fs::write(&prompt_p, "Detailed synthetic prompt for test shot.\n").unwrap();

    let srv = FakeFilmComfyServer::start(90, true);
    let (proj_before, _) = load_v4_workspace(&ws).unwrap();
    let orig_title = proj_before.shot(SAMPLE_SHOT1_ID).unwrap().title.clone();
    let orig_dir = proj_before.shot(SAMPLE_SHOT1_ID).unwrap().direction.clone();
    let orig_approved = proj_before
        .shot(SAMPLE_SHOT1_ID)
        .unwrap()
        .approved_take_id
        .clone();

    let args = json!({
        "shot": SAMPLE_SHOT1_ID,
        "tier": "draft",
        "prompt_file": prompt_p.display().to_string(),
        "seed": 40,
        "first": first_p.display().to_string(),
        "last": last_p.display().to_string(),
        "ref": [first_p.display().to_string(), ref_b_p.display().to_string()],
        "guide_video": guide_p.display().to_string(),
        "voice": voice_p.display().to_string(),
        "node": "gpu1",
        "gpu": 0,
        "endpoint": srv.url(),
        "confirm_single_click": true
    });

    // 1. --dry-run builds and prints the full graph with 0 network traffic
    let dry_opts = DispatchOptions {
        json: true,
        dry_run: true,
        root: Some(ws.clone()),
    };
    let dry_out = dispatch("live-gpu-shot", &args, &dry_opts);
    assert!(dry_out.ok, "dry-run failed: {}", dry_out.human_text);
    assert_eq!(dry_out.data["status"], "dry_run");
    assert_eq!(dry_out.data["workflow"]["7"]["class_type"], "MiniMaxH3ReferenceToVideo");
    assert_eq!(dry_out.data["workflow"]["80"]["inputs"]["frame_idx"], 0);
    assert_eq!(dry_out.data["workflow"]["81"]["inputs"]["frame_idx"], 89);
    assert_eq!(dry_out.data["workflow"]["97"]["inputs"]["positive"], json!(["81", 0]));
    assert_eq!(dry_out.data["workflow"]["11"]["inputs"]["noise_seed"], 40);
    assert_eq!(dry_out.data["workflow"]["10"]["inputs"]["steps"], 4);
    assert_eq!(dry_out.data["workflow"]["2"]["inputs"]["lora_name"], REF2VA_LORA_4STEP);
    assert_eq!(srv.st.lock().unwrap().uploads.len(), 0);
    assert_eq!(srv.st.lock().unwrap().prompts.len(), 0);

    // 1b. --steps 8 overrides 4-step profile and switches LoRA (Ref2VA & FL2VA); invalid --steps refused
    let mut args_8 = args.clone();
    args_8["steps"] = json!(8);
    let dry_8 = dispatch("live-gpu-shot", &args_8, &dry_opts);
    assert!(dry_8.ok, "dry-run --steps 8 failed: {}", dry_8.human_text);
    assert_eq!(dry_8.data["steps"], 8);
    assert_eq!(dry_8.data["workflow"]["10"]["inputs"]["steps"], 8);
    assert_eq!(dry_8.data["workflow"]["2"]["inputs"]["lora_name"], REF2VA_LORA_8STEP);

    let dry_fl8 = dispatch(
        "live-gpu-shot",
        &json!({
            "shot": SAMPLE_SHOT1_ID,
            "prompt_file": prompt_p.display().to_string(),
            "seed": 41,
            "steps": 8,
            "first": first_p.display().to_string(),
            "node": "gpu1",
            "gpu": 0,
            "endpoint": srv.url(),
            "confirm_single_click": true
        }),
        &dry_opts,
    );
    assert!(dry_fl8.ok, "dry-run FL2VA --steps 8 failed: {}", dry_fl8.human_text);
    assert_eq!(dry_fl8.data["workflow"]["1"]["inputs"]["unet_name"], FL2VA_UNET);
    assert_eq!(dry_fl8.data["workflow"]["2"]["inputs"]["lora_name"], FL2VA_LORA_8STEP);
    assert_eq!(dry_fl8.data["workflow"]["10"]["inputs"]["steps"], 8);

    let mut args_bad_steps = args.clone();
    args_bad_steps["steps"] = json!(6);
    let bad_steps = dispatch("live-gpu-shot", &args_bad_steps, &dry_opts);
    assert!(!bad_steps.ok);
    assert_eq!(bad_steps.exit_code, 2);

    // 2. Live execution via fake server: 5 unique uploads (first==ref0 deduped, last, ref_b, guide, voice) + 1 /prompt
    let live_opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(ws.clone()),
    };
    let out = dispatch("live-gpu-shot", &args, &live_opts);
    assert!(out.ok, "live submit failed: {}", out.human_text);
    {
        let st = srv.st.lock().unwrap();
        assert_eq!(st.uploads.len(), 5, "expected 5 unique uploads, got {:?}", st.uploads);
        assert_eq!(st.prompts.len(), 1, "expected strictly 1 POST /prompt");
        let posted = &st.prompts[0]["prompt"];
        assert_eq!(
            normalize_graph_for_comparison(posted),
            normalize_graph_for_comparison(&dry_out.data["workflow"])
        );
    }

    // 3. Verify take registration, recipe inputs/sha256/prompt/seed, unchanged title/direction/approval
    let (proj_after, _) = load_v4_workspace(&ws).unwrap();
    let shot_after = proj_after.shot(SAMPLE_SHOT1_ID).unwrap();
    assert_eq!(shot_after.title, orig_title, "shot title must never change");
    assert_eq!(shot_after.direction, orig_dir, "shot direction must never change");
    assert_eq!(shot_after.approved_take_id, orig_approved, "take must never auto-approve");

    let take_id = out.data["report"]["take_id"].as_str().unwrap();
    let take = proj_after.take(take_id).expect("registered take");
    let recipe = take.recipe.as_ref().expect("recipe recorded");
    assert_eq!(recipe.engine, "comfyui:minimax_h3_ref2va");
    assert_eq!(recipe.prompt, "Detailed synthetic prompt for test shot.");
    assert_eq!(recipe.seed, 40);
    let paths: Vec<&str> = recipe.inputs.iter().map(|i| i.path.as_str()).collect();
    for expected in [
        "inputs/shot_prompt.txt",
        "inputs/first.png",
        "inputs/last.png",
        "inputs/ref_b.png",
        "inputs/guide.mp4",
        "inputs/voice.wav",
    ] {
        assert!(paths.contains(&expected), "recipe missing {expected}: {paths:?}");
    }
    for inp in &recipe.inputs {
        assert_eq!(inp.sha256.len(), 64);
    }
}

#[test]
fn live_gpu_shot_refuses_all_invalid_inputs_cluster_disabled_and_broken_templates() {
    // A. vcue_cluster.json with gpu1 allow=false MUST refuse before any socket open
    let (ws_dis, missing_policy) = setup_h3_workspace("cluster_dis", 90, false);
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&missing_policy));
    let srv = FakeFilmComfyServer::start(90, true);
    let opts_dry = DispatchOptions {
        json: true,
        dry_run: true,
        root: Some(ws_dis.clone()),
    };
    let res_dis = dispatch(
        "live-gpu-shot",
        &json!({
            "shot": SAMPLE_SHOT1_ID,
            "seed": 1,
            "node": "gpu1",
            "gpu": 0,
            "endpoint": srv.url(),
            "confirm_single_click": true
        }),
        &opts_dry,
    );
    assert!(!res_dis.ok, "disabled gpu1 must be refused");
    assert!(res_dis.human_text.contains("allow=false"));
    assert_eq!(srv.st.lock().unwrap().prompts.len(), 0);

    // B. Enabled gpu1 workspace for all input refusal checks
    let (ws, _) = setup_h3_workspace("refusals", 90, true);
    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(ws.clone()),
    };
    let good_png = ws.join("good.png");
    let bad_txt = ws.join("not_media.txt");
    let empty_prompt = ws.join("empty_prompt.txt");
    fs::write(&good_png, minimal_png([1, 2, 3])).unwrap();
    fs::write(&bad_txt, "plain text").unwrap();
    fs::write(&empty_prompt, "   \n\t  ").unwrap();

    // Missing file
    let r_miss = dispatch(
        "live-gpu-shot",
        &json!({
            "shot": SAMPLE_SHOT1_ID,
            "first": ws.join("does_not_exist.png").display().to_string(),
            "node": "gpu1", "gpu": 0, "endpoint": srv.url(), "confirm_single_click": true
        }),
        &opts,
    );
    assert!(!r_miss.ok);

    // Wrong format: text as --first, PNG as --guide-video, PNG as --voice
    for (flag, file) in [
        ("first", &bad_txt),
        ("last", &bad_txt),
        ("guide_video", &good_png),
        ("voice", &good_png),
    ] {
        let r = dispatch(
            "live-gpu-shot",
            &json!({
                "shot": SAMPLE_SHOT1_ID,
                flag: file.display().to_string(),
                "node": "gpu1", "gpu": 0, "endpoint": srv.url(), "confirm_single_click": true
            }),
            &opts,
        );
        assert!(!r.ok, "expected format refusal for {flag}");
    }

    // Empty prompt file
    let r_ep = dispatch(
        "live-gpu-shot",
        &json!({
            "shot": SAMPLE_SHOT1_ID,
            "prompt_file": empty_prompt.display().to_string(),
            "node": "gpu1", "gpu": 0, "endpoint": srv.url(), "confirm_single_click": true
        }),
        &opts,
    );
    assert!(!r_ep.ok);

    // >5 refs
    let six_refs: Vec<String> = (0..6).map(|_| good_png.display().to_string()).collect();
    let r_refs = dispatch(
        "live-gpu-shot",
        &json!({
            "shot": SAMPLE_SHOT1_ID,
            "ref": six_refs,
            "node": "gpu1", "gpu": 0, "endpoint": srv.url(), "confirm_single_click": true
        }),
        &opts,
    );
    assert!(!r_refs.ok);

    // Non 5+17k frame count (59)
    let (ws_badf, _) = setup_h3_workspace("bad_frames", 59, true);
    let r_frames = dispatch(
        "live-gpu-shot",
        &json!({
            "shot": SAMPLE_SHOT1_ID,
            "seed": 1,
            "node": "gpu1", "gpu": 0, "endpoint": srv.url(), "confirm_single_click": true
        }),
        &DispatchOptions {
            json: true,
            dry_run: false,
            root: Some(ws_badf),
        },
    );
    assert!(!r_frames.ok);
    assert!(r_frames.human_text.contains("5 + 17k"));

    // Template with empty {{guidance_image}} or remaining {{foo}} refused before POST
    let tpl_empty_guide = ws.join("bad_tpl_empty.json");
    fs::write(
        &tpl_empty_guide,
        json!({
            "5": { "class_type": "LoadImage", "inputs": { "image": "{{guidance_image}}" } },
            "9": { "class_type": "SaveVideo", "inputs": { "filename_prefix": "{{filename_prefix}}" } }
        })
        .to_string(),
    )
    .unwrap();
    let r_tpl1 = dispatch(
        "live-gpu-shot",
        &json!({
            "shot": SAMPLE_SHOT1_ID,
            "workflow_template": tpl_empty_guide.display().to_string(),
            "node": "gpu1", "gpu": 0, "endpoint": srv.url(), "confirm_single_click": true
        }),
        &opts,
    );
    assert!(!r_tpl1.ok, "template with empty guidance_image must fail");

    let tpl_unreplaced = ws.join("bad_tpl_brace.json");
    fs::write(
        &tpl_unreplaced,
        json!({
            "2": { "class_type": "CLIPTextEncode", "inputs": { "text": "{{unknown_var}}" } }
        })
        .to_string(),
    )
    .unwrap();
    let r_tpl2 = dispatch(
        "live-gpu-shot",
        &json!({
            "shot": SAMPLE_SHOT1_ID,
            "workflow_template": tpl_unreplaced.display().to_string(),
            "node": "gpu1", "gpu": 0, "endpoint": srv.url(), "confirm_single_click": true
        }),
        &opts,
    );
    assert!(!r_tpl2.ok, "template with unsubstituted placeholder must fail");

    // :18191 still unconditionally blocked
    let r_18191 = dispatch(
        "live-gpu-shot",
        &json!({
            "shot": SAMPLE_SHOT1_ID,
            "seed": 1,
            "node": "gpu1", "gpu": 0, "endpoint": "http://127.0.0.1:18191", "confirm_single_click": true
        }),
        &opts,
    );
    assert!(!r_18191.ok);

    assert_eq!(srv.st.lock().unwrap().uploads.len(), 0);
    assert_eq!(srv.st.lock().unwrap().prompts.len(), 0);
}

#[test]
fn live_gpu_shot_film_offline_server_and_timeout_resume() {
    let (ws, missing_policy) = setup_h3_workspace("offline_resume", 90, true);
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&missing_policy));
    let first_p = ws.join("f.png");
    fs::write(&first_p, minimal_png([9, 8, 7])).unwrap();
    let prompt_p = ws.join("p.txt");
    fs::write(&prompt_p, "Resumable synthetic film shot.").unwrap();

    // 1. Offline server: bind ephemeral port and drop immediately
    let dead_port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(ws.clone()),
    };
    let r_off = dispatch(
        "live-gpu-shot",
        &json!({
            "shot": SAMPLE_SHOT1_ID,
            "prompt_file": prompt_p.display().to_string(),
            "first": first_p.display().to_string(),
            "seed": 12,
            "node": "gpu1",
            "gpu": 0,
            "endpoint": format!("http://127.0.0.1:{dead_port}"),
            "max_wait_secs": 2,
            "confirm_single_click": true
        }),
        &opts,
    );
    assert!(!r_off.ok, "offline server must fail");
    assert!(inspect_active_live_gpu_job(&ws).unwrap().is_none());

    // 2. Timeout then resume: ready=false -> poll times out, keeps active record; ready=true -> resumes without duplicate POST
    let srv = FakeFilmComfyServer::start(90, false);
    let mut req = SingleLiveGpuJobRequest::film_shot(
        SAMPLE_SHOT1_ID,
        LiveGpuFilmInputs {
            prompt_file: Some(prompt_p),
            first_frame: Some(first_p),
            ..Default::default()
        },
    )
    .with_explicit_user_click()
    .with_approved_endpoint(srv.url());
    req.target_node_id = "gpu1".into();
    req.target_gpu_index = 0;
    req.seed = Some(12);
    req.timeouts.poll_interval = Duration::from_millis(20);
    req.timeouts.max_wait = Duration::from_millis(120);

    let err_timeout =
        submit_single_live_gpu_job(&ws, &req, Arc::new(AtomicBool::new(false))).unwrap_err();
    assert!(err_timeout.contains("timeout"), "err={err_timeout}");
    assert!(inspect_active_live_gpu_job(&ws).unwrap().is_some());
    assert_eq!(srv.st.lock().unwrap().uploads.len(), 1);
    assert_eq!(srv.st.lock().unwrap().prompts.len(), 1);

    // Server finishes job; second invocation resumes with 0 extra uploads and 0 extra POST /prompt!
    {
        let mut g = srv.st.lock().unwrap();
        g.ready = true;
        g.running.clear();
    }
    req.timeouts.max_wait = Duration::from_secs(5);
    let rep = submit_single_live_gpu_job(&ws, &req, Arc::new(AtomicBool::new(false)))
        .expect("resume succeeds");
    assert!(rep.resumed_existing_job);
    assert_eq!(srv.st.lock().unwrap().uploads.len(), 1);
    assert_eq!(srv.st.lock().unwrap().prompts.len(), 1);
    assert!(inspect_active_live_gpu_job(&ws).unwrap().is_none());
}
