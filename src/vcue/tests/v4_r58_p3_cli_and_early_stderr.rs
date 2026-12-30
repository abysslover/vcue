//! R58 (v0.0.44) End-to-end binary CLI tests for P3 fixes:
//! 1. `vcue import-take` rejects unknown flags (`--keep-selection=true`, `--keep-selecton`,
//!    `--approve=true`, etc.) with `unknown flag` and exit code 2 without modifying disk (in live,
//!    `--dry-run`, and `--json` modes, with valid JSON on `--json`), while accepting all documented
//!    flags in any order plus spaced `true`/`false` booleans.
//! 2. 20-step `voice` edge-silence warnings are emitted to `stderr` strictly ONCE BEFORE submitting
//!    GPU jobs across `live-gpu-shot`, `render-batch-queue`, and `render-batch-queue --machine both`
//!    (even if the render/server subsequently fails), while keeping `--json` `stdout` pure JSON,
//!    skipping already-existing outputs, and leaving `stderr` empty on `--dry-run` or non-warning runs.
//! 3. `vcue import-take --help` accurately documents `--changed-only` behavior (currently selected
//!    take by default; any existing take of that shot when combined with `--keep-selection`).

use serde_json::{json, Value};
use std::f32::consts::PI;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use vcue_core::{create_gen09_sample_project, load_v4_workspace, save_v4_workspace_pair};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!(
        "vcue_r58_p3_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir ws");
    d
}

fn write_pcm16_wav(path: &Path, lead_s: f64, speech_s: f64, trail_s: f64) {
    let sr = 16_000u32;
    let n_lead = (lead_s * sr as f64).round() as usize;
    let n_speech = (speech_s * sr as f64).round() as usize;
    let n_trail = (trail_s * sr as f64).round() as usize;
    let total = n_lead + n_speech + n_trail;
    let data_bytes = (total * 2) as u32;
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
    buf.extend_from_slice(&1u16.to_le_bytes()); // mono
    buf.extend_from_slice(&sr.to_le_bytes());
    buf.extend_from_slice(&(sr * 2).to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for i in 0..total {
        let s = if i >= n_lead && i < n_lead + n_speech {
            let t = (i - n_lead) as f32 / sr as f32;
            ((2.0 * PI * 220.0 * t).sin() * 0.35 * 32767.0) as i16
        } else {
            0i16
        };
        buf.extend_from_slice(&s.to_le_bytes());
    }
    fs::write(path, buf).expect("write wav");
}

struct FailingMockServer {
    addr: String,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl FailingMockServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock");
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                        let mut req_buf = [0u8; 4096];
                        let _ = stream.read(&mut req_buf);
                        let resp = "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: 23\r\nConnection: close\r\n\r\n{\"error\":\"mock failed\"}";
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            addr: format!("http://127.0.0.1:{port}"),
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for FailingMockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[test]
fn r58_import_take_unknown_flag_rejection_and_help_wording() {
    let bin = env!("CARGO_BIN_EXE_vcue");
    let ws = temp_ws("import_take_flags");
    create_gen09_sample_project(&ws).expect("sample");
    let (p0, _) = load_v4_workspace(&ws).expect("load0");
    let s1 = p0.chapter.shot_ids[0].clone();
    let orig_sel = p0.shot(&s1).unwrap().selected_take_id.clone().unwrap();
    let src_mp4 = ws.join(&p0.take(&orig_sel).unwrap().video.path);
    let proj_before = fs::read(ws.join("vcue_project.json")).expect("read proj before");
    let ws_s = ws.display().to_string();
    let mp4_s = src_mp4.display().to_string();

    // 6. Help wording accurately distinguishes selected take vs --keep-selection
    let help = Command::new(bin)
        .args(["import-take", "--help"])
        .output()
        .expect("run help");
    assert!(help.status.success());
    let help_out = String::from_utf8_lossy(&help.stdout);
    assert!(
        help_out.contains("currently selected take"),
        "help missing selected-take detail: {help_out}"
    );
    assert!(
        help_out.contains("with --keep-selection, compares against any existing take"),
        "help missing keep-selection detail: {help_out}"
    );

    // 1. Unknown / typo flags fail with exit 2 and 'unknown flag' without mutating disk
    //    (live, --dry-run, and --json with valid JSON error payload)
    for bad_flag in ["--keep-selection=true", "--keep-selecton", "--approve=true", "--bogus"] {
        let out = Command::new(bin)
            .args(["import-take", "--root", &ws_s, "--shot", &s1, "--video", &mp4_s, bad_flag])
            .output()
            .expect("run bad flag");
        assert_eq!(out.status.code(), Some(2), "expected exit 2 for {bad_flag}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains(&format!("unknown flag '{bad_flag}'")),
            "expected unknown flag msg for {bad_flag}, got: {err}"
        );
        assert_eq!(fs::read(ws.join("vcue_project.json")).unwrap(), proj_before);

        let out_dry_json = Command::new(bin)
            .args([
                "import-take", "--json", "--dry-run", "--root", &ws_s,
                "--shot", &s1, "--video", &mp4_s, bad_flag,
            ])
            .output()
            .expect("run bad flag dry json");
        assert_eq!(out_dry_json.status.code(), Some(2), "expected exit 2 for {bad_flag} --dry-run --json");
        let parsed: Value = serde_json::from_slice(&out_dry_json.stdout)
            .expect("unknown flag --json must emit valid JSON");
        assert_eq!(parsed["status"], "error");
        assert!(
            parsed["error"]
                .as_str()
                .unwrap_or("")
                .contains(&format!("unknown flag '{bad_flag}'")),
            "unexpected JSON error: {parsed}"
        );
        assert_eq!(fs::read(ws.join("vcue_project.json")).unwrap(), proj_before);
    }

    // 2. Spaced true/false booleans on --approve, --changed-only, --keep-selection in any order
    let spaced_dry = Command::new(bin)
        .args([
            "import-take", "--approve", "false", "--changed-only", "true",
            "--keep-selection", "true", "--dry-run", "--json",
            "--video", &mp4_s, "--shot", &s1, "--root", &ws_s,
        ])
        .output()
        .expect("run spaced bool dry");
    assert!(spaced_dry.status.success(), "spaced bool dry failed: {}", String::from_utf8_lossy(&spaced_dry.stdout));
    let sj: Value = serde_json::from_slice(&spaced_dry.stdout).expect("spaced dry JSON");
    assert_eq!(sj["approve"], false);
    assert_eq!(sj["changed_only"], true);
    assert_eq!(sj["keep_selection"], true);

    let spaced_approve_dry = Command::new(bin)
        .args([
            "import-take", "--approve", "true", "--changed-only", "false",
            "--dry-run", "--json", "--root", &ws_s, "--shot", &s1, "--video", &mp4_s,
        ])
        .output()
        .expect("run spaced approve true");
    assert!(spaced_approve_dry.status.success());
    let saj: Value = serde_json::from_slice(&spaced_approve_dry.stdout).expect("spaced approve JSON");
    assert_eq!(saj["approve"], true);
    assert_eq!(saj["changed_only"], false);
    assert_eq!(fs::read(ws.join("vcue_project.json")).unwrap(), proj_before);

    // Valid live call (--json --keep-selection before --root/--shot/--video)
    let ok = Command::new(bin)
        .args([
            "import-take", "--json", "--keep-selection",
            "--video", &mp4_s, "--shot", &s1, "--root", &ws_s,
        ])
        .output()
        .expect("run valid keep-selection");
    assert!(ok.status.success(), "valid call failed: {}", String::from_utf8_lossy(&ok.stderr));
    let parsed: Value = serde_json::from_slice(&ok.stdout).expect("stdout must be valid JSON");
    assert_eq!(parsed["status"], "ok");
    assert_eq!(parsed["item"]["keep_selection"], true);
    let (p1, _) = load_v4_workspace(&ws).expect("load1");
    assert_eq!(
        p1.shot(&s1).unwrap().selected_take_id.as_deref(),
        Some(orig_sel.as_str())
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r58_early_stderr_warning_before_submit_keeps_stdout_json_clean() {
    let bin = env!("CARGO_BIN_EXE_vcue");
    let ws = temp_ws("early_stderr");
    create_gen09_sample_project(&ws).expect("sample");
    let (mut p0, h0) = load_v4_workspace(&ws).expect("load0");
    let s1 = p0.chapter.shot_ids[0].clone();
    p0.shot_mut(&s1).unwrap().duration_frames = 56;
    save_v4_workspace_pair(&ws, &p0, &h0).expect("save 56f");

    // Enable live GPU in workspace model catalog
    let models_path = ws.join("vcue_models.json");
    let mut models_val: Value =
        serde_json::from_slice(&fs::read(&models_path).expect("read models")).expect("parse models");
    models_val["allow_live_gpu"] = json!(true);
    fs::write(&models_path, serde_json::to_vec_pretty(&models_val).unwrap()).unwrap();

    let first_png = ws.join("sheets/shem_front.png");
    assert!(first_png.is_file(), "sample first frame png must exist");
    let long_wav = ws.join("voice_long.wav");
    write_pcm16_wav(&long_wav, 1.20, 1.0, 0.10);
    let short_wav = ws.join("voice_short.wav");
    write_pcm16_wav(&short_wav, 0.08, 1.0, 0.05);

    let mock1 = FailingMockServer::start();
    let policy_path = ws.join("gpu_policy.json");
    fs::write(
        &policy_path,
        serde_json::to_vec_pretty(&json!({
            "approved_endpoint": mock1.addr,
            "approved_local_endpoint": "http://127.0.0.1:18191",
            "max_batch_jobs": 4,
            "reserved_gpus": ["other_reserved:gpu0"]
        }))
        .unwrap(),
    )
    .unwrap();

    let ws_s = ws.display().to_string();
    let first_s = first_png.display().to_string();
    let long_s = long_wav.display().to_string();
    let short_s = short_wav.display().to_string();
    let expected_prefix = format!("warning: shot '{s1}' 20-step voice has long edge silence");

    // 1. live-gpu-shot --dry-run --json: warning in JSON stdout, NO stderr
    let dry_live = Command::new(bin)
        .env("TMPDIR", &ws)
        .env("VCUE_GPU_POLICY_PATH", &policy_path)
        .args([
            "live-gpu-shot", "--root", &ws_s, "--shot", &s1,
            "--steps", "20", "--width", "1344", "--height", "768", "--node", "gpu1",
            "--first", &first_s, "--voice", &long_s,
            "--confirm-single-click", "--dry-run", "--json",
        ])
        .output()
        .expect("run live dry-run");
    assert!(
        dry_live.status.success(),
        "live dry-run failed: stdout={} stderr={}",
        String::from_utf8_lossy(&dry_live.stdout),
        String::from_utf8_lossy(&dry_live.stderr)
    );
    let dry_json: Value = serde_json::from_slice(&dry_live.stdout).expect("dry-run JSON");
    assert_eq!(dry_json["voice_silence_warnings"].as_array().unwrap().len(), 1);
    assert!(
        dry_live.stderr.is_empty(),
        "dry-run must not emit stderr warning: {}",
        String::from_utf8_lossy(&dry_live.stderr)
    );

    // 2. live-gpu-shot real run --json against failing server:
    //    stderr receives the 20-step warning strictly ONCE before submit/failure; stdout is pure JSON!
    let exec_live = Command::new(bin)
        .env("TMPDIR", &ws)
        .env("VCUE_GPU_POLICY_PATH", &policy_path)
        .args([
            "live-gpu-shot", "--root", &ws_s, "--shot", &s1,
            "--steps", "20", "--width", "1344", "--height", "768", "--node", "gpu1",
            "--first", &first_s, "--voice", &long_s,
            "--confirm-single-click", "--max-wait-secs", "5", "--json",
        ])
        .output()
        .expect("run live failing");
    assert!(!exec_live.status.success(), "failing mock server should fail live-gpu-shot");
    let exec_stderr = String::from_utf8_lossy(&exec_live.stderr);
    assert_eq!(
        exec_stderr.matches(&expected_prefix).count(),
        1,
        "expected exactly 1 early stderr warning before submit failure, got: {exec_stderr}"
    );
    assert!(exec_stderr.contains("leading=1.200s"));
    let exec_json: Value = serde_json::from_slice(&exec_live.stdout)
        .expect("live-gpu-shot --json stdout must stay valid JSON");
    assert_eq!(exec_json["status"], "error");

    // 2b. live-gpu-shot with clean short voice leaves stderr empty
    let exec_clean = Command::new(bin)
        .env("TMPDIR", &ws)
        .env("VCUE_GPU_POLICY_PATH", &policy_path)
        .args([
            "live-gpu-shot", "--root", &ws_s, "--shot", &s1,
            "--steps", "20", "--width", "1344", "--height", "768", "--node", "gpu1",
            "--first", &first_s, "--voice", &short_s,
            "--confirm-single-click", "--max-wait-secs", "5", "--json",
        ])
        .output()
        .expect("run live clean voice");
    assert!(!exec_clean.status.success());
    assert!(
        exec_clean.stderr.is_empty(),
        "non-warning run must not emit stderr: {}",
        String::from_utf8_lossy(&exec_clean.stderr)
    );

    // 3. render-batch-queue (single & --machine both) + skip-existing check
    let existing_out = ws.join("renders/already_done.mp4");
    fs::create_dir_all(existing_out.parent().unwrap()).unwrap();
    fs::write(&existing_out, b"existing dummy mp4").unwrap();

    let jobs_path = ws.join("jobs.json");
    fs::write(
        &jobs_path,
        serde_json::to_vec_pretty(&json!([
            {
                "make": "film",
                "out": "renders/s1_long.mp4",
                "shot_id": s1,
                "args": {
                    "prompt": "speaking shot",
                    "seed": 7,
                    "w": 1344,
                    "h": 768,
                    "n": 56,
                    "steps": 20,
                    "first": first_s,
                    "voice": long_s
                }
            },
            {
                "make": "film",
                "out": "renders/already_done.mp4",
                "shot_id": "already_done_shot",
                "args": {
                    "prompt": "existing output skipped",
                    "seed": 8,
                    "w": 1344,
                    "h": 768,
                    "n": 56,
                    "steps": 20,
                    "first": first_s,
                    "voice": long_s
                }
            }
        ]))
        .unwrap(),
    )
    .unwrap();
    let jobs_s = jobs_path.display().to_string();

    // 3a. batch --dry-run --json keeps stderr empty & skips already-existing job
    let dry_batch = Command::new(bin)
        .env("TMPDIR", &ws)
        .env("VCUE_GPU_POLICY_PATH", &policy_path)
        .args([
            "render-batch-queue", "--root", &ws_s, "--jobs", &jobs_s,
            "--machine", "gpu1", "--endpoint", &mock1.addr, "--dry-run", "--json",
        ])
        .output()
        .expect("run batch dry-run");
    assert!(dry_batch.status.success());
    let dry_b_json: Value = serde_json::from_slice(&dry_batch.stdout).expect("batch dry JSON");
    assert_eq!(dry_b_json["report"]["voice_silence_warnings"].as_array().unwrap().len(), 1);
    assert!(dry_batch.stderr.is_empty());

    // 3b. batch single-machine real execution --json emits warning strictly ONCE to stderr before
    //     submit (skipping already_done_shot) and keeps stdout pure JSON
    let exec_batch = Command::new(bin)
        .env("TMPDIR", &ws)
        .env("VCUE_GPU_POLICY_PATH", &policy_path)
        .args([
            "render-batch-queue", "--root", &ws_s, "--jobs", &jobs_s,
            "--machine", "gpu1", "--endpoint", &mock1.addr, "--max-wait-secs", "5", "--json",
        ])
        .output()
        .expect("run batch failing");
    let batch_stderr = String::from_utf8_lossy(&exec_batch.stderr);
    assert_eq!(
        batch_stderr.matches(&expected_prefix).count(),
        1,
        "expected exactly 1 early batch stderr warning, got: {batch_stderr}"
    );
    assert!(
        !batch_stderr.contains("already_done_shot"),
        "skipped existing job must not emit warning: {batch_stderr}"
    );
    let batch_json: Value = serde_json::from_slice(&exec_batch.stdout)
        .expect("render-batch-queue --json stdout must stay valid JSON");
    assert_eq!(
        batch_json["report"]["voice_silence_warnings"].as_array().unwrap().len(),
        1
    );

    // 3c. batch --machine both --dry-run --json keeps stderr empty & reports 1 warning in JSON
    let dry_both = Command::new(bin)
        .env("TMPDIR", &ws)
        .env("VCUE_GPU_POLICY_PATH", &policy_path)
        .args([
            "render-batch-queue", "--root", &ws_s, "--jobs", &jobs_s,
            "--machine", "both", "--endpoint", &mock1.addr,
            "--local-endpoint", "http://127.0.0.1:18191",
            "--dry-run", "--json",
        ])
        .output()
        .expect("run batch both dry-run");
    assert!(
        dry_both.status.success(),
        "batch both dry-run failed: {}",
        String::from_utf8_lossy(&dry_both.stdout)
    );
    assert!(
        dry_both.stderr.is_empty(),
        "--machine both --dry-run must not emit stderr: {}",
        String::from_utf8_lossy(&dry_both.stderr)
    );
    let dry_both_json: Value = serde_json::from_slice(&dry_both.stdout)
        .expect("render-batch-queue --machine both --dry-run --json stdout must be valid JSON");
    assert_eq!(
        dry_both_json["voice_silence_warnings"].as_array().unwrap().len(),
        1
    );

    let _ = fs::remove_dir_all(&ws);
}
