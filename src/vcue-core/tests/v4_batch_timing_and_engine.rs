//! Regression tests for ComfyUI `/history` execution timing (`status.messages`),
//! `work/render_batch_times.jsonl` `seconds` numeric-vs-null persistence, and unified
//! `recipe.engine` (`comfyui:minimax_h3_ref2va` / `comfyui:minimax_h3_fl2va`) in
//! `render_batch_queue` + `render_batch_resume`.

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
use std::time::Duration;
use vcue_core::v4_sample::*;
use vcue_core::*;
use vcue_job::http::{parse_history_elapsed_seconds, ComfyClient};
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
    fn set(reserved: Option<&str>, policy_path: Option<&Path>, tmpdir: &Path) -> Self {
        let lock = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let (prev_res, prev_pol, prev_tmp) = (
            std::env::var(ENV_VCUE_RESERVED_GPUS).ok(),
            std::env::var(ENV_VCUE_GPU_POLICY_PATH).ok(),
            std::env::var("TMPDIR").ok(),
        );
        let _ = fs::create_dir_all(tmpdir);
        std::env::set_var("TMPDIR", tmpdir);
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
        "vcue_timing_eng_{tag}_{}_{}",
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
                crc = if (crc & 1) != 0 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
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

fn valid_mp4_bytes(dir: &Path, frames: u32) -> Vec<u8> {
    let p = dir.join(format!("sample_{frames}f.mp4"));
    let st = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            &format!("color=c=0x224466:s=672x384:r=24:d={:.4}", frames as f64 / 24.0),
            "-frames:v",
            &frames.to_string(),
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            p.to_str().unwrap(),
        ])
        .status()
        .expect("ffmpeg must be available");
    assert!(st.success(), "ffmpeg failed generating test mp4");
    fs::read(&p).unwrap()
}

#[derive(Clone)]
enum TimingMode {
    StartEndMs(u64, u64),
    MissingStart,
    MissingSuccess,
    NoMessagesLegacyMetaOnly,
}

struct FakeState {
    png: Vec<u8>,
    mp4: Vec<u8>,
    timings_in_order: Vec<TimingMode>,
    next_idx: usize,
    entries: BTreeMap<String, Value>,
}

struct FakeServer {
    port: u16,
    stop: Arc<AtomicBool>,
}

impl FakeServer {
    fn start(png: Vec<u8>, mp4: Vec<u8>, timings_in_order: Vec<TimingMode>) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert_ne!(port, 18191, "tests must NEVER bind real :18191");
        l.set_nonblocking(true).unwrap();
        let st = Arc::new(Mutex::new(FakeState {
            png,
            mp4,
            timings_in_order,
            next_idx: 0,
            entries: BTreeMap::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (st2, stop2) = (Arc::clone(&st), Arc::clone(&stop));
        thread::spawn(move || {
            while !stop2.load(Ordering::SeqCst) {
                match l.accept() {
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
        Self { port, stop }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn handle_conn(conn: &mut TcpStream, st: &Arc<Mutex<FakeState>>) {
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
            k.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse().ok())
                .flatten()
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
    let send = |s: &mut TcpStream, ct: &str, b: &[u8]| {
        let _ = s.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                b.len()
            )
            .as_bytes(),
        );
        let _ = s.write_all(b);
    };

    if line.starts_with("POST /upload/image") {
        let s = String::from_utf8_lossy(body);
        let fname = s
            .split("filename=\"")
            .nth(1)
            .and_then(|x| x.split('"').next())
            .unwrap_or("img.png");
        send(
            conn,
            "application/json",
            json!({ "name": fname, "subfolder": "", "type": "input" })
                .to_string()
                .as_bytes(),
        );
    } else if line.starts_with("POST /prompt") {
        let v: Value = serde_json::from_slice(body).unwrap_or(json!({}));
        let pid = v["prompt_id"].as_str().unwrap_or("pid").to_string();
        let is_film = v["prompt"].get("19").is_some();
        let mut g = st.lock().unwrap();
        let mode = g
            .timings_in_order
            .get(g.next_idx)
            .cloned()
            .unwrap_or(TimingMode::StartEndMs(1_735_400_000_000, 1_735_400_010_000));
        g.next_idx += 1;
        let status = match mode {
            TimingMode::StartEndMs(s_ms, e_ms) => json!({
                "status_str": "success",
                "completed": true,
                "messages": [
                    ["execution_start", { "prompt_id": pid, "timestamp": s_ms }],
                    ["execution_cached", { "nodes": [], "prompt_id": pid, "timestamp": s_ms + 10 }],
                    ["execution_success", { "prompt_id": pid, "timestamp": e_ms }]
                ]
            }),
            TimingMode::MissingStart => json!({
                "status_str": "success",
                "completed": true,
                "messages": [
                    ["execution_success", { "prompt_id": pid, "timestamp": 1_735_400_012_000u64 }]
                ]
            }),
            TimingMode::MissingSuccess => json!({
                "status_str": "success",
                "completed": true,
                "messages": [
                    ["execution_start", { "prompt_id": pid, "timestamp": 1_735_400_000_000u64 }]
                ]
            }),
            TimingMode::NoMessagesLegacyMetaOnly => json!({
                "status_str": "success",
                "completed": true
            }),
        };
        let outputs = if is_film {
            json!({ "19": { "videos": [{ "filename": "out.mp4", "subfolder": "", "type": "output" }] } })
        } else {
            json!({ "27": { "images": [{ "filename": "out.png", "subfolder": "", "type": "output" }] } })
        };
        let mut entry = json!({ "status": status, "outputs": outputs });
        if matches!(mode, TimingMode::NoMessagesLegacyMetaOnly) {
            entry["meta"] = json!({ "seconds": 99.5 });
        }
        g.entries.insert(pid.clone(), entry);
        send(
            conn,
            "application/json",
            json!({ "prompt_id": pid }).to_string().as_bytes(),
        );
    } else if line.starts_with("GET /history/") {
        let id = line
            .split_whitespace()
            .nth(1)
            .unwrap_or("")
            .trim_start_matches("/history/");
        let g = st.lock().unwrap();
        let resp = g
            .entries
            .get(id)
            .map(|e| json!({ id: e }))
            .unwrap_or_else(|| json!({}));
        send(conn, "application/json", resp.to_string().as_bytes());
    } else if line.starts_with("GET /view") {
        let g = st.lock().unwrap();
        if line.contains("out.mp4") {
            send(conn, "video/mp4", &g.mp4);
        } else {
            send(conn, "image/png", &g.png);
        }
    } else {
        send(
            conn,
            "application/json",
            br#"{"queue_running":[],"queue_pending":[]}"#,
        );
    }
}

#[test]
fn comfyui_history_elapsed_seconds_parses_real_messages_and_returns_none_when_incomplete() {
    let valid = json!({
        "status": {
            "status_str": "success",
            "completed": true,
            "messages": [
                ["execution_start", { "prompt_id": "p1", "timestamp": 1_735_400_000_000u64 }],
                ["execution_cached", { "nodes": [], "prompt_id": "p1", "timestamp": 1_735_400_000_120u64 }],
                ["execution_success", { "prompt_id": "p1", "timestamp": 1_735_400_012_345u64 }]
            ]
        }
    });
    let s = parse_history_elapsed_seconds(&valid).expect("must compute seconds");
    assert!((s - 12.345).abs() < 1e-6, "got {s}");

    let missing_start = json!({
        "status": {
            "status_str": "success",
            "completed": true,
            "messages": [["execution_success", { "timestamp": 1_735_400_012_000u64 }]]
        }
    });
    assert_eq!(parse_history_elapsed_seconds(&missing_start), None);

    let missing_success = json!({
        "status": {
            "status_str": "success",
            "completed": true,
            "messages": [["execution_start", { "timestamp": 1_735_400_000_000u64 }]]
        }
    });
    assert_eq!(parse_history_elapsed_seconds(&missing_success), None);

    let legacy_only = json!({
        "status": { "status_str": "success", "completed": true },
        "meta": { "seconds": 42.0 }
    });
    assert_eq!(parse_history_elapsed_seconds(&legacy_only), None);
}

#[test]
fn batch_queue_records_real_elapsed_seconds_null_when_missing_and_exact_h3_engine() {
    let ws = temp_ws("timing_and_engine");
    create_gen09_sample_project(&ws).unwrap();
    let (mut proj, hist) = v4_workflow::load_v4_workspace(&ws).unwrap();
    proj.shot_mut(SAMPLE_SHOT1_ID).unwrap().duration_frames = 22;
    v4_workflow::save_v4_workspace_pair(&ws, &proj, &hist).unwrap();

    let mut cat = ModelCatalog::default_pre_gpu();
    cat.allow_live_gpu = true;
    cat.save_atomic(ws.join(MODELS_V1_FILENAME)).unwrap();

    let png = minimal_png([10, 20, 30]);
    let mp4 = valid_mp4_bytes(&ws, 22);
    let srv = FakeServer::start(
        png.clone(),
        mp4.clone(),
        vec![
            TimingMode::StartEndMs(1_735_400_000_000, 1_735_400_014_250), // 14.25s (still 1)
            TimingMode::MissingStart,                                     // null (still 2)
            TimingMode::MissingSuccess,                                   // null (film FL2VA)
            TimingMode::StartEndMs(1_735_400_000_000, 1_735_400_037_500), // 37.5s (film Ref2VA)
            TimingMode::NoMessagesLegacyMetaOnly,                         // null (still 3)
        ],
    );

    let pol = ws.join("gpu_policy.json");
    fs::write(
        &pol,
        json!({
            "reserved_gpus": ["reserved-node:gpu7"],
            "approved_endpoint": srv.url(),
            "max_batch_jobs": 20
        })
        .to_string(),
    )
    .unwrap();
    let tmp = ws.join("tmp");
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&pol), &tmp);

    fs::create_dir_all(ws.join("pose")).unwrap();
    let src_img = ws.join("pose/src.png");
    let ref_img = ws.join("pose/ref.png");
    fs::write(&src_img, &png).unwrap();
    fs::write(&ref_img, minimal_png([90, 80, 70])).unwrap();

    let jobs = vec![
        RenderBatchJob {
            out: "o/s1.png".into(),
            make: "still".into(),
            args: json!({"prompt": "still 1", "images": ["pose/src.png"], "seed": 1}),
            shot_id: None,
            tier: None,
            select: true,
        },
        RenderBatchJob {
            out: "o/s2.png".into(),
            make: "still".into(),
            args: json!({"prompt": "still 2", "images": ["pose/src.png"], "seed": 2}),
            shot_id: None,
            tier: None,
            select: true,
        },
        RenderBatchJob {
            out: "o/f_fl2va.mp4".into(),
            make: "film".into(),
            args: json!({
                "prompt": "film fl2va", "seed": 10, "w": 672, "h": 384, "n": 22, "steps": 4,
                "first": "pose/src.png", "last": "pose/src.png"
            }),
            shot_id: Some(SAMPLE_SHOT1_ID.into()),
            tier: Some("draft".into()),
            select: true,
        },
        RenderBatchJob {
            out: "o/f_ref2va.mp4".into(),
            make: "film".into(),
            args: json!({
                "prompt": "film ref2va", "seed": 11, "w": 672, "h": 384, "n": 22, "steps": 4,
                "first": "pose/src.png", "refs": ["pose/ref.png"]
            }),
            shot_id: Some(SAMPLE_SHOT1_ID.into()),
            tier: Some("draft".into()),
            select: true,
        },
        RenderBatchJob {
            out: "o/s3.png".into(),
            make: "still".into(),
            args: json!({"prompt": "still 3", "images": ["pose/src.png"], "seed": 3}),
            shot_id: None,
            tier: None,
            select: true,
        },
    ];

    let mut cfg = RenderBatchQueueConfig::default().with_approved_endpoint(srv.url());
    cfg.portion_release_pause_ms = 5;
    cfg.retry_delay_ms = 5;

    let rep = run_render_batch_queue(&ws, &jobs, &cfg, Arc::new(AtomicBool::new(false)))
        .expect("batch run");
    assert_eq!(rep.completed, 5);
    assert!(rep.failed.is_empty());

    // 1. Verify work/render_batch_times.jsonl has real seconds OR null (never 0 on missing!)
    let times_raw = fs::read_to_string(ws.join("work/render_batch_times.jsonl")).unwrap();
    let rows: Vec<Value> = times_raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 5);
    let by_out: BTreeMap<String, Value> = rows
        .into_iter()
        .map(|r| (r["out"].as_str().unwrap().to_string(), r))
        .collect();

    // Note: partition_jobs_into_portions orders stills first (s1, s2, s3), then films (f_fl2va, f_ref2va)!
    // So server call order is: [0]=s1 (14.25), [1]=s2 (MissingStart -> null), [2]=s3 (MissingSuccess -> null),
    // [3]=f_fl2va (37.5), [4]=f_ref2va (NoMessagesLegacyMetaOnly -> null).
    assert_eq!(by_out["o/s1.png"]["seconds"].as_f64(), Some(14.25));
    assert!(
        by_out["o/s2.png"]["seconds"].is_null(),
        "missing execution_start must log null, got {:?}",
        by_out["o/s2.png"]["seconds"]
    );
    assert!(
        by_out["o/s3.png"]["seconds"].is_null(),
        "missing execution_success must log null, got {:?}",
        by_out["o/s3.png"]["seconds"]
    );
    assert_eq!(by_out["o/f_fl2va.mp4"]["seconds"].as_f64(), Some(37.5));
    assert!(
        by_out["o/f_ref2va.mp4"]["seconds"].is_null(),
        "missing status.messages must log null (not legacy meta or 0), got {:?}",
        by_out["o/f_ref2va.mp4"]["seconds"]
    );

    // Also verify ComfyClient::get_history (components/job/src/http.rs) agrees with LiveComfyAdapter!
    let client = ComfyClient::new(&srv.url(), Duration::from_secs(5)).unwrap();
    let pid_first = client
        .post_prompt("verify_http_client", &json!({ "1": {} }))
        .unwrap();
    let hist_entry = client
        .get_history(&pid_first)
        .unwrap()
        .expect("history entry");
    assert_eq!(hist_entry.elapsed_seconds, Some(10.0));

    // 2. Verify registered film takes use canonical engines matching live-gpu-shot!
    let (proj_after, _) = v4_workflow::load_v4_workspace(&ws).unwrap();
    let batch_takes: Vec<&Take> = proj_after
        .takes
        .iter()
        .filter(|t| t.id.contains("_batch_"))
        .collect();
    assert_eq!(batch_takes.len(), 2);
    let fl_take = batch_takes
        .iter()
        .find(|t| t.recipe.as_ref().unwrap().prompt == "film fl2va")
        .expect("fl2va take");
    let ref_take = batch_takes
        .iter()
        .find(|t| t.recipe.as_ref().unwrap().prompt == "film ref2va")
        .expect("ref2va take");
    assert_eq!(
        fl_take.recipe.as_ref().unwrap().engine,
        ENGINE_MINIMAX_H3_FL2VA
    );
    assert_eq!(
        ref_take.recipe.as_ref().unwrap().engine,
        ENGINE_MINIMAX_H3_REF2VA
    );
    assert_eq!(
        film_recipe_engine_from_roles(&fl_take.recipe.as_ref().unwrap().role_inputs),
        ENGINE_MINIMAX_H3_FL2VA
    );
    assert_eq!(
        film_recipe_engine_from_roles(&ref_take.recipe.as_ref().unwrap().role_inputs),
        ENGINE_MINIMAX_H3_REF2VA
    );
}
