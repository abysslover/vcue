//! Pillar 4 E2E tests (v0.0.62):
//! - Local mock HTTP server for `Supertonic-3` returning real PCM16 WAV -> `vcue run-stage tts
//!   --provider supertonic-3 --fx god_cathedral_v1` produces a valid processed WAV + SHA-256 provenance.
//! - `--dry-run --json` emits full `supertonic-3` + `god_cathedral_v1` plan with zero network calls.
//! - Real synthetic MP4 segments (smooth boundary vs sharp jump boundary) -> `vcue assemble-segments
//!   --mode stitch --detect-mae-jumps --mae-threshold 15.0 --bridge-silent` detects the jump
//!   boundary (ignoring smooth boundary), extracts `first+last` anchor PNGs, and stitches a bridge clip.

use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use vcue_core::commands::run_cli_outcome;
use vcue_core::v4_workflow::save_v4_workspace_pair;
use vcue_job::{synthesize_mock_pcm16_wav, ModelCatalog, TtsSynthRequest, VoiceFxPreset, MODELS_V1_FILENAME};
use vcue_model::{
    Chapter, Line, ProjectHistoryV4, ProjectV4, QualityTier, Shot, ShotLineRef, SCHEMA_PROJECT_V4,
};
use vcue_splice::{find_ffmpeg_bin, probe_video_info};

fn temp_ws(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(1);
    let d = crate::base_temp_dir().join(format!(
        "vcue_r77_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn setup_tts_workspace(ws: &Path) {
    let catalog = ModelCatalog::default_pre_gpu();
    catalog.save_atomic(ws.join(MODELS_V1_FILENAME)).unwrap();
    let project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: "ch01".to_string(),
            title: "Test Chapter".to_string(),
            fps: 24,
            width: 320,
            height: 180,
            shot_ids: vec!["s1".to_string()],
            bgm_regions: vec![],
            bgm_candidates: vec![],
            selected_bgm_candidate_id: None,
            script: vec![],
            bgm_mix: None,
            bgm_dips: vec![],
        },
        lines: vec![Line {
            id: "l1".to_string(),
            speaker: "god".to_string(),
            text: "Let there be light across the deep.".to_string(),
            tts_text: None,
            voice_id: "god_deep_v1".to_string(),
            audio: None,
            audio_text_sha256: None,
            subtitle_only: false,
        }],
        shots: vec![Shot {
            id: "s1".to_string(),
            title: "Opening".to_string(),
            direction: "Wide dark waters".to_string(),
            duration_frames: 48,
            lines: vec![ShotLineRef {
                line_id: "l1".to_string(),
                offset_frames: 0,
            }],
            sheet_ids: vec![],
            selected_take_id: None,
            approved_take_id: None,
            quality_tier: QualityTier::Standard,
            blocking: None,
            first_frames: vec![],
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: false,
            part_label: None,
            act_label: None,
        }],
        takes: vec![],
        repairs: vec![],
        sheets: vec![],
        sets: vec![],
        objects: Vec::new(),
    };
    let history = ProjectHistoryV4::default();
    save_v4_workspace_pair(ws, &project, &history).unwrap();
}

fn gen_solid_mp4(ffmpeg: &Path, out: &Path, rgb_hex: &str, frames: u32) {
    let status = Command::new(ffmpeg)
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            &format!("color=c={rgb_hex}:s=64x64:r=24"),
            "-frames:v",
            &frames.to_string(),
            "-c:v",
            "libx264",
            "-crf",
            "0",
            "-pix_fmt",
            "yuv420p",
            &out.to_string_lossy(),
        ])
        .status()
        .expect("spawn ffmpeg");
    assert!(status.success(), "ffmpeg color gen failed for {rgb_hex}");
}

#[test]
fn supertonic3_tts_http_fx_and_dry_run_plan() {
    let ws = temp_ws("tts_st3");
    setup_tts_workspace(&ws);
    let ws_s = ws.to_string_lossy().to_string();

    // 1. models-status lists supertonic-3 and still providers
    let ms = run_cli_outcome(&["models-status", "--root", &ws_s, "--json"].map(String::from));
    assert!(ms.ok, "models-status failed: {}", ms.human_text);
    let tts_ids: Vec<&str> = ms.data["tts_providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_str().unwrap())
        .collect();
    assert!(tts_ids.contains(&"supertonic-3"));
    let still_ids: Vec<&str> = ms.data["still_providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_str().unwrap())
        .collect();
    for id in ["p-image-oss", "qwen-edit", "ideogram-4.6"] {
        assert!(still_ids.contains(&id), "missing still provider {id}");
    }

    // 2. --dry-run --json emits full plan with 0 network calls
    let hit = Arc::new(AtomicBool::new(false));
    let dry = run_cli_outcome(
        &[
            "run-stage",
            "--root",
            &ws_s,
            "--stage",
            "tts",
            "--provider",
            "supertonic-3",
            "--voice-profile",
            "god_deep_v1",
            "--fx",
            "god_cathedral_v1",
            "--endpoint",
            "http://127.0.0.1:1",
            "--dry-run",
            "--json",
        ]
        .map(String::from),
    );
    assert!(dry.ok, "dry-run failed: {}", dry.human_text);
    assert_eq!(dry.data["provider"], "supertonic-3");
    assert_eq!(dry.data["fx_preset"], "god_cathedral_v1");
    let plan0 = &dry.data["plans"][0];
    assert_eq!(plan0["endpoint"], "http://127.0.0.1:1/synthesize");
    assert!(plan0["fx_filtergraph"].as_str().unwrap().contains("aecho="));
    assert!(!hit.load(Ordering::SeqCst));

    // 3. Real local mock HTTP server returning valid PCM16 WAV -> FX chain applied + SHA-256 provenance
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let hit_srv = hit.clone();
    let srv = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut req_bytes = Vec::new();
        let mut chunk = [0u8; 4096];
        let mut expected_total: Option<usize> = None;
        loop {
            let n = stream.read(&mut chunk).unwrap();
            if n == 0 { break; }
            req_bytes.extend_from_slice(&chunk[..n]);
            if expected_total.is_none() {
                if let Some(pos) = req_bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                    let hdr = String::from_utf8_lossy(&req_bytes[..pos]);
                    let cl = hdr.lines().find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.trim().eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok())?
                    }).unwrap_or(0);
                    expected_total = Some(pos + 4 + cl);
                }
            }
            if let Some(tot) = expected_total {
                if req_bytes.len() >= tot { break; }
            }
        }
        let req_str = String::from_utf8_lossy(&req_bytes);
        assert!(req_str.starts_with("POST /synthesize HTTP/1.1"), "bad req: {req_str}");
        hit_srv.store(true, Ordering::SeqCst);
        let wav = synthesize_mock_pcm16_wav(&TtsSynthRequest {
            text: "Let there be light across the deep.".to_string(),
            speaker: "god".to_string(),
            voice_profile: "god_deep_v1".to_string(),
            fx_preset: VoiceFxPreset::None,
            speed: 1.0,
            seed: 42,
            sample_rate: 48_000,
            output_wav: PathBuf::from("/work/mock.wav"),
        });
        let hdr = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            wav.len()
        );
        stream.write_all(hdr.as_bytes()).unwrap();
        stream.write_all(&wav).unwrap();
        stream.flush().unwrap();
        let _ = stream.shutdown(std::net::Shutdown::Write);
    });

    let ep = format!("http://{}", addr);
    let live = run_cli_outcome(
        &[
            "run-stage",
            "--root",
            &ws_s,
            "--stage",
            "tts",
            "--provider",
            "supertonic-3",
            "--voice-profile",
            "god_deep_v1",
            "--fx",
            "god_cathedral_v1",
            "--endpoint",
            &ep,
            "--json",
        ]
        .map(String::from),
    );
    srv.join().unwrap();
    assert!(hit.load(Ordering::SeqCst), "mock server was not called");
    assert!(live.ok, "live supertonic-3 failed: {}", live.human_text);
    assert_eq!(live.data["executed_count"], 1);
    let r0 = &live.data["results"][0];
    assert_eq!(r0["fx_applied"], true);
    let raw_sha = r0["raw_sha256"].as_str().unwrap();
    let out_sha = r0["output_sha256"].as_str().unwrap();
    assert_eq!(raw_sha.len(), 64);
    assert_eq!(out_sha.len(), 64);
    assert_ne!(raw_sha, out_sha, "god_cathedral_v1 FX must transform raw WAV bytes");

    let out_wav = ws.join(r0["audio_path"].as_str().unwrap());
    let prov_path = ws.join(r0["provenance_path"].as_str().unwrap());
    assert!(out_wav.is_file());
    assert!(prov_path.is_file());
    let wav_bytes = fs::read(&out_wav).unwrap();
    assert_eq!(&wav_bytes[0..4], b"RIFF");
    assert_eq!(&wav_bytes[8..12], b"WAVE");
    let prov: Value = serde_json::from_slice(&fs::read(&prov_path).unwrap()).unwrap();
    assert_eq!(prov["output_sha256"], out_sha);

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn assemble_segments_detects_mae_jump_extracts_anchors_and_stitches_bridge() {
    let ws = temp_ws("mae_bridge");
    let ffmpeg = find_ffmpeg_bin().expect("ffmpeg available");
    let ws_s = ws.to_string_lossy().to_string();

    // 3 segments: seg0 (#101010) -> seg1 (#141414, smooth MAE ~4) -> seg2 (#f0f0f0, sharp jump MAE > 15)
    let s0 = ws.join("seg0.mp4");
    let s1 = ws.join("seg1.mp4");
    let s2 = ws.join("seg2.mp4");
    let bridge = ws.join("bridge_1.mp4");
    gen_solid_mp4(&ffmpeg, &s0, "0x101010", 5);
    gen_solid_mp4(&ffmpeg, &s1, "0x141414", 5);
    gen_solid_mp4(&ffmpeg, &s2, "0xf0f0f0", 5);
    gen_solid_mp4(&ffmpeg, &bridge, "0x808080", 5);

    let plan = json!({
        "shot_id": "s1",
        "target_frames": 15,
        "fps": 24,
        "segments": [
            { "label": "a", "prompt": "seg a", "seed": 1, "render_frames": 5, "trim_start": 0, "trim_end": 5, "voice": { "kind": "none" }, "part_video": "seg0.mp4" },
            { "label": "b", "prompt": "seg b", "seed": 2, "render_frames": 5, "trim_start": 0, "trim_end": 5, "voice": { "kind": "none" }, "part_video": "seg1.mp4" },
            { "label": "c", "prompt": "seg c", "seed": 3, "render_frames": 5, "trim_start": 0, "trim_end": 5, "voice": { "kind": "none" }, "part_video": "seg2.mp4" }
        ]
    });
    fs::write(ws.join("plan.json"), serde_json::to_vec_pretty(&plan).unwrap()).unwrap();

    // 1. Detect MAE jump + extract anchor PNGs + stitch provided bridge clip + silent WAV
    let out = run_cli_outcome(
        &[
            "assemble-segments",
            "--root",
            &ws_s,
            "--mode",
            "stitch",
            "--plan",
            "plan.json",
            "--out",
            "bridged.mp4",
            "--detect-mae-jumps",
            "--mae-threshold",
            "15.0",
            "--bridge-silent",
            "--bridge-frames",
            "20",
            "--grid",
            "h3",
            "--anchor-dir",
            "anchors",
            "--silent-wav",
            "anchors/silence.wav",
            "--bridge-clip",
            "1=bridge_1.mp4",
            "--json",
        ]
        .map(String::from),
    );
    assert!(out.ok, "assemble-segments mae/bridge failed: {}", out.human_text);
    assert_eq!(out.data["mae_jump_count"], 1);
    let reps = out.data["boundary_mae_reports"].as_array().unwrap();
    assert_eq!(reps.len(), 2);
    assert_eq!(reps[0]["is_jump"], false);
    assert_eq!(reps[1]["is_jump"], true);
    assert!(reps[1]["mae"].as_f64().unwrap() > 150.0);

    let spans = out.data["bridge_spans"].as_array().unwrap();
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0]["boundary_index"], 1);
    assert_eq!(spans[0]["grid_bridge_frames"], 22);

    assert!(ws.join("anchors/bridge_01_first.png").is_file());
    assert!(ws.join("anchors/bridge_01_last.png").is_file());
    assert!(ws.join("anchors/bridge_plan.json").is_file());
    assert!(ws.join("anchors/silence.wav").is_file());

    let stitched = ws.join("bridged.mp4");
    assert!(stitched.is_file());
    let info = probe_video_info(&ffmpeg, &stitched).unwrap();
    // 5 (seg0) + 4 (seg1 tail trimmed) + 5 (bridge) + 4 (seg2 head trimmed) = 18 frames
    assert_eq!(info.frame_count, 18);

    let _ = fs::remove_dir_all(&ws);
}
