//! V12 Wave 2 Web Studio End-to-End HTTP tests:
//! 1. `GET /api/v0/watch` exposes `waveform.voice_peaks_db`, `waveform.music_peaks_db`,
//!    `waveform.dip_windows`, and `waveform.god_duck_db`.
//! 2. `GET /api/v0/audio-stems` builds/caches separate pre-mix stems (`voice_r{rev}.wav`
//!    and `bgm_r{rev}.wav`) and returns playable URLs serving HTTP 200 with valid RIFF WAVE headers.

#[allow(dead_code)]
use crate::common::{get_json, scratch_dir, send_http, serial_guard, write_test_wav};
use std::fs;
use std::path::Path;
use vcue_core::save_v4_workspace_pair;
use vcue_model::{
    BgmCandidate, BgmDip, BgmMixConfig, BgmRegion, Chapter, FileRef, Line, ProjectHistoryV4,
    ProjectV4, QualityTier, ScriptEntry, Shot, ShotAnchor, ShotLineRef, SCHEMA_PROJECT_V4,
};
use vcue_web::{start_web_server, WebServerConfig};

fn setup_v12_stems_workspace(ws: &Path) {
    fs::create_dir_all(ws.join("media/audio")).unwrap();

    let voice_rel = "media/audio/line_01.wav";
    let voice_abs = ws.join(voice_rel);
    write_test_wav(&voice_abs, 440.0);
    let voice_ref = FileRef::from_file(&voice_abs, voice_rel).unwrap();

    let god_rel = "media/audio/line_god.wav";
    let god_abs = ws.join(god_rel);
    write_test_wav(&god_abs, 180.0);
    let god_ref = FileRef::from_file(&god_abs, god_rel).unwrap();

    let bgm_rel = "media/audio/bgm_01.wav";
    let bgm_abs = ws.join(bgm_rel);
    write_test_wav(&bgm_abs, 220.0);
    let bgm_ref = FileRef::from_file(&bgm_abs, bgm_rel).unwrap();

    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: "ch_v12_web".to_string(),
            title: "V12 Web Dual Stems".to_string(),
            fps: 24,
            width: 320,
            height: 180,
            shot_ids: vec![
                "sh_01".to_string(),
                "sh_02".to_string(),
                "sh_03".to_string(),
            ],
            bgm_candidates: vec![BgmCandidate {
                id: "bgm_cand_0001".to_string(),
                label: "Opening Theme".to_string(),
                audio: bgm_ref.clone(),
                seed: 7,
                prompt: "Calm orchestral strings".to_string(),
                structure: "intro-outro".to_string(),
                duration_sec: 4,
                recipe: None,
            }],
            selected_bgm_candidate_id: Some("bgm_cand_0001".to_string()),
            bgm_regions: vec![BgmRegion {
                id: "reg_main".to_string(),
                audio: bgm_ref,
                start: ShotAnchor {
                    shot_id: "sh_01".to_string(),
                    offset_frames: 0,
                },
                end: ShotAnchor {
                    shot_id: "sh_03".to_string(),
                    offset_frames: 48,
                },
                source_in_ms: 0,
                source_out_ms: None,
                candidate_id: Some("bgm_cand_0001".to_string()),
                gain_db: 0.0,
                duck_db: -9.0,
                fade_in_ms: 80,
                fade_out_ms: 80,
            }],
            script: vec![
                ScriptEntry {
                    id: "sc_1".to_string(),
                    verse: Some("1".to_string()),
                    speaker: "Narrator".to_string(),
                    say: "voice".to_string(),
                    shot_id: Some("sh_01".to_string()),
                    text: "Opening narration".to_string(),
                    part_label: Some("Part 1".to_string()),
                    act_label: Some("Act 1".to_string()),
                    adapted: false,
                },
                ScriptEntry {
                    id: "sc_2".to_string(),
                    verse: Some("2".to_string()),
                    speaker: "God".to_string(),
                    say: "voice".to_string(),
                    shot_id: Some("sh_02".to_string()),
                    text: "Peace across the valley".to_string(),
                    part_label: Some("Part 1".to_string()),
                    act_label: Some("Act 1".to_string()),
                    adapted: false,
                },
            ],
            bgm_mix: Some(BgmMixConfig {
                under_god_db: Some(-12.0),
                ..BgmMixConfig::default()
            }),
            bgm_dips: vec![BgmDip {
                id: "dip_1".to_string(),
                start: ShotAnchor {
                    shot_id: "sh_03".to_string(),
                    offset_frames: 6,
                },
                end: ShotAnchor {
                    shot_id: "sh_03".to_string(),
                    offset_frames: 42,
                },
                db: -19.0,
                fade_down_ms: 300,
                fade_up_ms: 400,
                reason: Some("Hushed moment".to_string()),
            }],
        },
        sheets: Vec::new(),
        lines: vec![
            Line {
                id: "ln_01".to_string(),
                speaker: "Narrator".to_string(),
                text: "Opening narration".to_string(),
                tts_text: None,
                voice_id: "narrator".to_string(),
                audio: Some(voice_ref),
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "ln_02".to_string(),
                speaker: "God".to_string(),
                text: "Peace across the valley".to_string(),
                tts_text: None,
                voice_id: "god".to_string(),
                audio: Some(god_ref),
                audio_text_sha256: None,
                subtitle_only: false,
            },
        ],
        shots: vec![
            Shot {
                id: "sh_01".to_string(),
                title: "Shot 1".to_string(),
                direction: "Opening horizon".to_string(),
                duration_frames: 36,
                lines: vec![ShotLineRef {
                    line_id: "ln_01".to_string(),
                    offset_frames: 0,
                }],
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: Some("Part 1".to_string()),
                act_label: Some("Act 1".to_string()),
            },
            Shot {
                id: "sh_02".to_string(),
                title: "Shot 2".to_string(),
                direction: "God speaks".to_string(),
                duration_frames: 36,
                lines: vec![ShotLineRef {
                    line_id: "ln_02".to_string(),
                    offset_frames: 0,
                }],
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: Some("Part 1".to_string()),
                act_label: Some("Act 1".to_string()),
            },
            Shot {
                id: "sh_03".to_string(),
                title: "Shot 3".to_string(),
                direction: "Hushed dip beat".to_string(),
                duration_frames: 48,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: Some("Part 1".to_string()),
                act_label: Some("Act 2".to_string()),
            },
        ],
        takes: Vec::new(),
        repairs: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    save_v4_workspace_pair(ws, &proj, &ProjectHistoryV4::new()).expect("save v12 web ws");
}

fn assert_valid_riff_wave(bytes: &[u8], label: &str) {
    assert!(
        bytes.len() > 44,
        "{label}: WAV body too short ({} bytes)",
        bytes.len()
    );
    assert_eq!(&bytes[0..4], b"RIFF", "{label}: missing RIFF header");
    assert_eq!(&bytes[8..12], b"WAVE", "{label}: missing WAVE header");
}

#[test]
fn v12_web_watch_exposes_db_dual_waveform_and_audio_stems_endpoint() {
    let _guard = serial_guard();
    let ws = scratch_dir("v12_dual_stems");
    setup_v12_stems_workspace(&ws);

    let mut srv = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        auto_port_fallback: true,
        lang_override: Some("en".to_string()),
        demo: false,
    })
    .expect("start v12 web server");
    let port = srv.port();

    // 1. GET /api/v0/watch exposes voice_peaks_db, music_peaks_db, dip_windows, god_duck_db
    let (st, watch) = get_json(port, "/api/v0/watch");
    assert_eq!(st, 200, "watch failed: {watch}");
    assert_eq!(watch["ok"], true);
    let wf = &watch["waveform"];
    let v_peaks = wf["voice_peaks_db"].as_array().expect("voice_peaks_db");
    let m_peaks = wf["music_peaks_db"].as_array().expect("music_peaks_db");
    let dips = wf["dip_windows"].as_array().expect("dip_windows");
    assert!(!v_peaks.is_empty());
    assert!(!m_peaks.is_empty());
    assert!(
        v_peaks.iter().any(|v| v.as_f64().unwrap_or(0.0) > 0.1),
        "expected audible voice_peaks_db"
    );
    assert!(
        m_peaks.iter().any(|v| v.as_f64().unwrap_or(0.0) > 0.1),
        "expected audible music_peaks_db"
    );
    assert_eq!(dips.len(), 1);
    assert!((dips[0][2].as_f64().unwrap() - (-19.0)).abs() < 0.01);
    assert!((wf["god_duck_db"].as_f64().unwrap() - (-12.0)).abs() < 0.01);

    // 2. GET /api/v0/audio-stems builds and caches voice_r{rev}.wav & bgm_r{rev}.wav
    let (st, stems) = get_json(port, "/api/v0/audio-stems");
    assert_eq!(st, 200, "audio-stems failed: {stems}");
    assert_eq!(stems["ok"], true);
    assert_eq!(stems["has_voice"], true);
    assert_eq!(stems["has_bgm"], true);
    assert!(stems["total_sec"].as_f64().unwrap() >= 4.9);
    let rev = stems["rev"].as_u64().expect("rev");
    let voice_url = stems["voice_url"].as_str().expect("voice_url");
    let bgm_url = stems["bgm_url"].as_str().expect("bgm_url");
    assert!(
        voice_url.contains(&format!("work/watch_stems/voice_r{rev}.wav")),
        "unexpected voice_url: {voice_url}"
    );
    assert!(
        bgm_url.contains(&format!("work/watch_stems/bgm_r{rev}.wav")),
        "unexpected bgm_url: {bgm_url}"
    );

    // Second request hits cached stem WAVs identically
    let (st2, stems2) = get_json(port, "/api/v0/audio-stems");
    assert_eq!(st2, 200);
    assert_eq!(stems2["voice_url"], stems["voice_url"]);
    assert_eq!(stems2["bgm_url"], stems["bgm_url"]);

    // 3. Both voice_url and bgm_url stream HTTP 200 with valid RIFF WAVE headers
    let voice_resp = send_http(port, "GET", voice_url, &[], &[]);
    assert_eq!(voice_resp.status, 200, "voice stem HTTP failed");
    assert_valid_riff_wave(&voice_resp.body, "voice stem");

    let bgm_resp = send_http(port, "GET", bgm_url, &[], &[]);
    assert_eq!(bgm_resp.status, 200, "bgm stem HTTP failed");
    assert_valid_riff_wave(&bgm_resp.body, "bgm stem");

    // 4. Verify embedded /app.js serves valid JS containing dual-lane & stem wiring
    let js_resp = send_http(port, "GET", "/app.js", &[], &[]);
    assert_eq!(js_resp.status, 200);
    let js_str = String::from_utf8_lossy(&js_resp.body);
    assert!(js_str.contains("/api/v0/audio-stems"));
    assert!(js_str.contains("watchVoiceAudio"));
    assert!(js_str.contains("watchBgmAudio"));

    srv.shutdown();
}
