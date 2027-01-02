//! V10 Wave 2B End-to-End HTTP tests for `vcue-web`:
//! 1. `GET /api/v0/watch` returns `waveform`, `script`, and `shots_watch` (4-tier URLs + lines).
//! 2. `POST /api/remarks/lico-session` + `POST /api/remarks/add` with range + mock `VCUE_LICO_BIN`
//!    returns immediately (`lico_status == "sending"`), background thread stores reply ->
//!    `GET /api/version` detects `remarks_mtime_ms` bump -> `GET /api/remarks` has reply + `"replied"`.
//! 3. External `vcue_core::import_take_for_shot` mutates disk -> `GET /api/version` auto-reloads
//!    new take into running server -> `GET /api/v0/watch` serves updated `video_url` AND
//!    `GET /api/remarks` shows `fixed_watch_again == true`.

#[allow(dead_code)]
use crate::common::{get_json, post_json, scratch_dir, send_http, serial_guard, write_test_wav};
use serde_json::json;
use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};
use vcue_core::{import_take_for_shot, save_v4_workspace_pair};
use vcue_model::{
    BgmCandidate, BlockingPassOutputs, Chapter, FileRef, GuidanceMode, KeyframeCandidate, Line,
    ProjectHistoryV4, ProjectV4, QualityTier, ScriptEntry, Shot, ShotBlocking, ShotLineRef, Take,
    TakeOrigin, SCHEMA_PROJECT_V4,
};
use vcue_splice::{
    synthesize_keyframe_png, synthesize_shot_mp4, SynthTierStyle, SynthVisualSpec,
};
use vcue_web::{start_web_server, WebServerConfig};

fn create_mock_lico_script(dir: &Path, reply_answer: &str) -> std::path::PathBuf {
    let script_path = dir.join("mock_lico.sh");
    let body = format!(
        "#!/bin/sh\ncat >/dev/null\nsleep 0.08\nprintf '{{\"ok\":true,\"answer\":\"%s\"}}\\n' '{reply_answer}'\n"
    );
    fs::write(&script_path, body).expect("write mock lico script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&script_path).expect("stat script").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script_path, perms).expect("chmod mock lico");
    }
    script_path
}

fn setup_v10_watch_workspace(ws: &Path) {
    fs::create_dir_all(ws.join("media/takes")).unwrap();
    fs::create_dir_all(ws.join("media/keyframes")).unwrap();
    fs::create_dir_all(ws.join("media/blocking")).unwrap();
    fs::create_dir_all(ws.join("media/audio")).unwrap();

    // Shot 1: has initial video take
    let s1_rel = "media/takes/sh_01_init.mp4";
    let s1_abs = ws.join(s1_rel);
    synthesize_shot_mp4(
        &s1_abs,
        &SynthVisualSpec::new(320, 180, 24, 48, 11, SynthTierStyle::Draft, "sh_01_init"),
    )
    .expect("synth sh_01 mp4");
    let s1_ref = FileRef::from_file(&s1_abs, s1_rel).unwrap();

    // Shot 2: has first-frame PNG fallback only
    let ff2_rel = "media/keyframes/sh_02_ff.png";
    let ff2_abs = ws.join(ff2_rel);
    synthesize_keyframe_png(&ff2_abs, 320, 180, 22, SynthTierStyle::Standard)
        .expect("synth ff2 png");
    let ff2_ref = FileRef::from_file(&ff2_abs, ff2_rel).unwrap();

    // Shot 3: has blocking viewport PNG fallback only
    let blk3_rel = "media/blocking/sh_03_vp.png";
    let blk3_abs = ws.join(blk3_rel);
    synthesize_keyframe_png(&blk3_abs, 320, 180, 33, SynthTierStyle::Standard)
        .expect("synth blk3 png");
    let blk3_ref = FileRef::from_file(&blk3_abs, blk3_rel).unwrap();

    // BGM WAV + Voice WAV
    let bgm_rel = "media/audio/bgm_01.wav";
    let bgm_abs = ws.join(bgm_rel);
    write_test_wav(&bgm_abs, 220.0);
    let bgm_ref = FileRef::from_file(&bgm_abs, bgm_rel).unwrap();

    let voice_rel = "media/audio/line_01.wav";
    let voice_abs = ws.join(voice_rel);
    write_test_wav(&voice_abs, 440.0);
    let voice_ref = FileRef::from_file(&voice_abs, voice_rel).unwrap();

    let mut blk3 = ShotBlocking::default_stage(None);
    blk3.mode = GuidanceMode::Stage3D;
    blk3.passes = BlockingPassOutputs {
        viewport_png: Some(blk3_ref),
        ..Default::default()
    };

    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: "ch_v10_watch".to_string(),
            title: "V10 Watch E2E Chapter".to_string(),
            fps: 24,
            width: 320,
            height: 180,
            shot_ids: vec![
                "sh_01".to_string(),
                "sh_02".to_string(),
                "sh_03".to_string(),
                "sh_04".to_string(),
            ],
            bgm_regions: Vec::new(),
            bgm_candidates: vec![BgmCandidate {
                id: "bgm_cand_0001".to_string(),
                label: "Opening Theme".to_string(),
                audio: bgm_ref,
                seed: 7,
                prompt: "Calm orchestral strings".to_string(),
                structure: "intro-outro".to_string(),
                duration_sec: 4,
                recipe: None,
            }],
            selected_bgm_candidate_id: Some("bgm_cand_0001".to_string()),
            script: vec![
                ScriptEntry {
                    id: "sc_1".to_string(),
                    verse: Some("1".to_string()),
                    speaker: "Narrator".to_string(),
                    say: "voice".to_string(),
                    shot_id: Some("sh_01".to_string()),
                    text: "In the beginning the light broke over the waters.".to_string(),
                    part_label: None, act_label: Some("Act 1".to_string()),
                    adapted: false,
                },
                ScriptEntry {
                    id: "sc_2".to_string(),
                    verse: Some("2".to_string()),
                    speaker: "God".to_string(),
                    say: "voice".to_string(),
                    shot_id: Some("sh_02".to_string()),
                    text: "Let there be peace across the valley.".to_string(),
                    part_label: None, act_label: Some("Act 2".to_string()),
                    adapted: false,
                },
            ],
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        lines: vec![
            Line {
                id: "ln_01".to_string(),
                speaker: "Narrator".to_string(),
                text: "Opening narration line".to_string(),
                tts_text: None,
                voice_id: "narrator".to_string(),
                audio: Some(voice_ref),
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "ln_02".to_string(),
                speaker: "Narrator".to_string(),
                text: "Subtitle only caption at frame 24".to_string(),
                tts_text: None,
                voice_id: "narrator".to_string(),
                audio: None,
                audio_text_sha256: None,
                subtitle_only: true,
            },
        ],
        shots: vec![
            Shot {
                id: "sh_01".to_string(),
                title: "Opening Horizon".to_string(),
                direction: "Slow pan over calm sea".to_string(),
                duration_frames: 48,
                lines: vec![
                    ShotLineRef {
                        line_id: "ln_01".to_string(),
                        offset_frames: 0,
                    },
                    ShotLineRef {
                        line_id: "ln_02".to_string(),
                        offset_frames: 24,
                    },
                ],
                sheet_ids: Vec::new(),
                selected_take_id: Some("tk_sh_01_init".to_string()),
                approved_take_id: None,
                quality_tier: QualityTier::Draft,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None, act_label: Some("Act 1".to_string()),
            },
            Shot {
                id: "sh_02".to_string(),
                title: "Voice Over Valley".to_string(),
                direction: "Golden clouds parting".to_string(),
                duration_frames: 36,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: vec![KeyframeCandidate {
                    id: "kf_02_1".to_string(),
                    image: ff2_ref,
                    recipe: None,
                }],
                selected_first_frame_id: Some("kf_02_1".to_string()),
                approved_first_frame_id: Some("kf_02_1".to_string()),
                no_first_frame: false,
                part_label: None, act_label: Some("Act 2".to_string()),
            },
            Shot {
                id: "sh_03".to_string(),
                title: "Blocking Preview".to_string(),
                direction: "Wide 3D stage layout".to_string(),
                duration_frames: 24,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: Some(blk3),
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None, act_label: Some("Act 2".to_string()),
            },
            Shot {
                id: "sh_04".to_string(),
                title: "Slate Fallback Shot".to_string(),
                direction: "Pure slate card shot with no media yet".to_string(),
                duration_frames: 24,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Draft,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None, act_label: Some("Act 2".to_string()),
            },
        ],
        takes: vec![Take {
            id: "tk_sh_01_init".to_string(),
            shot_id: "sh_01".to_string(),
            origin: TakeOrigin::Imported,
            video: s1_ref,
            in_frame: 0,
            frame_count: 48,
            parent_take_id: None,
            repair_id: None,
            recipe: None,
            quality_tier: Some(QualityTier::Draft),
            first_frame_sha256: None,
        }],
        repairs: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };

    save_v4_workspace_pair(ws, &proj, &ProjectHistoryV4::new()).expect("save v10 ws");
}

struct EnvRestore {
    key: &'static str,
    prev: Option<std::ffi::OsString>,
}

impl EnvRestore {
    fn set(key: &'static str, val: &Path) -> Self {
        let prev = std::env::var_os(key);
        std::env::set_var(key, val);
        Self { key, prev }
    }
}

impl Drop for EnvRestore {
    fn drop(&mut self) {
        if let Some(ref v) = self.prev {
            std::env::set_var(self.key, v);
        } else {
            std::env::remove_var(self.key);
        }
    }
}

#[test]
fn v10_web_watch_waveform_lico_live_reply_and_external_take_hot_reload() {
    let _guard = serial_guard();
    let ws = scratch_dir("v10_watch");
    let ext_dir = scratch_dir("v10_ext");
    setup_v10_watch_workspace(&ws);

    let mock_lico = create_mock_lico_script(&ext_dir, "Adjusted sh_01 lighting on frames 12..30");
    let _env_guard = EnvRestore::set("VCUE_LICO_BIN", &mock_lico);

    let mut srv = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        auto_port_fallback: true,
        lang_override: Some("en".to_string()),
        demo: false,
    })
    .expect("start v10 web server");
    let port = srv.port();

    // 1. GET /api/v0/watch returns waveform, script, shots_watch (4 tiers) & chapter_audio_url
    let (st, watch0) = get_json(port, "/api/v0/watch");
    assert_eq!(st, 200, "watch0 failed: {watch0}");
    assert_eq!(watch0["ok"], true);
    let wf = &watch0["waveform"];
    let peaks = wf["peaks"].as_array().expect("peaks array");
    assert!(!peaks.is_empty() && peaks.len() <= 640);
    assert_eq!(wf["total_frames"], 132);
    assert_eq!(wf["fps"], 24);
    assert!(!wf["music_spans"].as_array().unwrap().is_empty());
    assert!(!wf["god_windows"].as_array().unwrap().is_empty());
    assert!(!wf["voice_windows"].as_array().unwrap().is_empty());
    assert_eq!(wf["act_borders"].as_array().unwrap().len(), 2);

    let script = watch0["script"].as_array().expect("script array");
    assert_eq!(script.len(), 2);
    assert_eq!(script[1]["speaker"], "God");

    let shots = watch0["shots_watch"].as_array().expect("shots_watch array");
    assert_eq!(shots.len(), 4);
    let init_video_url = shots[0]["video_url"]
        .as_str()
        .expect("sh_01 has video_url")
        .to_string();
    assert!(init_video_url.starts_with("/api/media/media/takes/sh_01_init.mp4"));
    assert_eq!(shots[0]["lines"].as_array().unwrap().len(), 2);
    assert_eq!(shots[0]["lines"][1]["subtitle_only"], true);
    assert_eq!(shots[0]["lines"][1]["offset_frames"], 24);
    assert!(shots[1]["video_url"].is_null());
    assert!(shots[1]["first_frame_url"]
        .as_str()
        .unwrap()
        .contains("sh_02_ff.png"));
    assert!(shots[2]["blocking_url"]
        .as_str()
        .unwrap()
        .contains("sh_03_vp.png"));
    assert!(shots[3]["video_url"].is_null());
    assert!(shots[3]["first_frame_url"].is_null());
    assert!(shots[3]["blocking_url"].is_null());
    assert!(watch0["chapter_audio_url"]
        .as_str()
        .unwrap()
        .contains("bgm_01.wav"));

    // 2. Configure Lico session -> add ranged remark -> background mock Lico replies -> /api/version detects bump
    let (st, sess_resp) = post_json(
        port,
        "/api/remarks/lico-session",
        &json!({ "session": "mock-director-agent" }),
    );
    assert_eq!(st, 200, "set lico-session failed: {sess_resp}");
    assert_eq!(sess_resp["lico_session"], "mock-director-agent");

    let (st, list0) = get_json(port, "/api/remarks");
    assert_eq!(st, 200);
    assert_eq!(list0["lico_session"], "mock-director-agent");

    let (st, add_resp) = post_json(
        port,
        "/api/remarks/add",
        &json!({
            "text": "Warm up rim light in this beat",
            "context": {
                "tab": "watch",
                "shot_id": "sh_01",
                "local_frame": 12,
                "global_frame": 12,
                "range_start_frame": 12,
                "range_end_frame": 30,
                "range_start_global": 12,
                "range_end_global": 30,
                "chapter_time_sec": 0.5
            }
        }),
    );
    assert_eq!(st, 200, "add remark failed: {add_resp}");
    assert_eq!(add_resp["lico_dispatched"], true);
    assert_eq!(add_resp["remark"]["lico_status"], "sending");
    assert_eq!(
        add_resp["remark"]["context"]["video_path"],
        "media/takes/sh_01_init.mp4"
    );
    assert_eq!(add_resp["remark"]["context"]["range_start_frame"], 12);
    assert_eq!(add_resp["remark"]["context"]["range_end_frame"], 30);

    let (st, ver_before_reply) = get_json(port, "/api/version");
    assert_eq!(st, 200);
    let rem_ms_before = ver_before_reply["remarks_mtime_ms"].as_u64().unwrap();

    // Poll /api/version until background thread writes reply and bumps remarks_mtime_ms
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut saw_reply = false;
    let mut saw_mtime_bump = false;
    while Instant::now() < deadline {
        let (st_v, v_now) = get_json(port, "/api/version");
        assert_eq!(st_v, 200);
        if v_now["remarks_mtime_ms"].as_u64().unwrap() > rem_ms_before {
            saw_mtime_bump = true;
        }
        let (st_r, rem_now) = get_json(port, "/api/remarks");
        assert_eq!(st_r, 200);
        if rem_now["remarks"][0]["lico_status"] == "replied" {
            assert_eq!(
                rem_now["remarks"][0]["reply"],
                "Adjusted sh_01 lighting on frames 12..30"
            );
            saw_reply = true;
            if saw_mtime_bump {
                break;
            }
        }
        thread::sleep(Duration::from_millis(40));
    }
    assert!(saw_reply, "background Lico reply did not arrive in time");
    assert!(
        saw_mtime_bump,
        "GET /api/version did not observe remarks_mtime_ms bump after Lico reply"
    );

    // 3. External CLI take import mutates disk -> GET /api/version auto-reloads running server
    let (st, ver_before_import) = get_json(port, "/api/version");
    assert_eq!(st, 200);
    let proj_ms_before = ver_before_import["project_mtime_ms"].as_u64().unwrap();
    let proj_rev_before = ver_before_import["project_rev"].as_u64().unwrap();

    let new_take_src = ext_dir.join("sh_01_v2.mp4");
    synthesize_shot_mp4(
        &new_take_src,
        &SynthVisualSpec::new(320, 180, 24, 48, 99, SynthTierStyle::Highlight, "sh_01_v2"),
    )
    .expect("synth sh_01_v2 mp4");

    let imported = import_take_for_shot(&ws, "sh_01", &new_take_src, false)
        .expect("external import_take_for_shot");
    assert_eq!(imported.shot_id, "sh_01");
    assert_eq!(imported.remarks_marked_fixed, 0);

    let (st, ver_after_import) = get_json(port, "/api/version");
    assert_eq!(st, 200);
    assert!(
        ver_after_import["project_mtime_ms"].as_u64().unwrap() > proj_ms_before,
        "project_mtime_ms should bump on external import: before={proj_ms_before} after={ver_after_import}"
    );
    assert!(
        ver_after_import["project_rev"].as_u64().unwrap() > proj_rev_before,
        "project_rev should bump on external import"
    );

    let (st, watch_after) = get_json(port, "/api/v0/watch");
    assert_eq!(st, 200);
    let updated_video_url = watch_after["shots_watch"][0]["video_url"]
        .as_str()
        .expect("updated sh_01 video_url");
    assert_ne!(updated_video_url, init_video_url);
    assert!(
        updated_video_url.contains("sh_01_imp_"),
        "expected imported take URL, got {updated_video_url}"
    );

    // Verify updated media URL actually streams HTTP 200 with video/mp4 content-type
    let media_resp = send_http(port, "GET", updated_video_url, &[], &[]);
    assert_eq!(media_resp.status, 200);
    assert!(
        media_resp
            .header("content-type")
            .unwrap_or("")
            .starts_with("video/"),
        "expected video/* content-type, got {:?}",
        media_resp.header("content-type")
    );
    assert!(!media_resp.body.is_empty());

    // Verify GET /api/remarks moves old sh_01 remark to prior_count without falsely setting fixed_watch_again
    let (st, rem_after) = get_json(port, "/api/remarks");
    assert_eq!(st, 200);
    assert_eq!(rem_after["current_count"], 0);
    assert_eq!(rem_after["prior_count"], 1);
    assert_eq!(rem_after["remarks"][0]["version_state"], "prior");
    assert!(rem_after["remarks"][0].get("fixed_watch_again").is_none() || rem_after["remarks"][0]["fixed_watch_again"].is_null());

    srv.shutdown();
}
