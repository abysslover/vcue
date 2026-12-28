//! End-to-end localhost HTTP API tests for V-BGM1 Chapter BGM Candidates:
//! - `POST /api/audio/bgm-candidate/import` (4 non-destructive drafts + invalid rejection)
//! - `POST /api/audio/bgm-candidate/select` (switching + Undo + media streaming)
//! - Embedded UI `/app.js` exposes BGM candidate player and selector controls

#[allow(dead_code)]
mod common;

use common::{get_json, post_json, scratch_dir, send_http, serial_guard, GEN09_V31_PLAN};
use serde_json::json;
use std::f64::consts::PI;
use std::fs;
use std::path::Path;
use vcue_audio::{write_wav_pcm16, WavAudio};
use vcue_gui_primitives::prefs::CONFIG_DIR_ENV;
use vcue_web::{start_web_server, WebServerConfig};

fn write_bgm_wav(path: &Path, freq_hz: f64) {
    let sr = 48_000u32;
    let frames = sr as usize; // 1.0s stereo
    let mut samples = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let t = (i as f64) / (sr as f64);
        let s = ((2.0 * PI * freq_hz * t).sin() as f32) * 0.35;
        samples.push(s);
        samples.push(s);
    }
    write_wav_pcm16(
        path,
        &WavAudio {
            sample_rate: sr,
            channels: 2,
            samples,
        },
    )
    .expect("write bgm wav");
}

#[test]
fn web_api_bgm_candidates_import_select_undo_and_ui_assets() {
    let _g = serial_guard();
    let ws = scratch_dir("v_bgm_web_ws");
    let cfg_dir = scratch_dir("v_bgm_web_cfg");
    let ext_dir = scratch_dir("v_bgm_web_ext");
    std::env::set_var(CONFIG_DIR_ENV, &cfg_dir);

    let mut srv = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        auto_port_fallback: true,
        lang_override: Some("en".to_string()),
        demo: false,
    })
    .expect("start web server");
    let port = srv.port();

    // Seed workspace project
    let plan_file = ws.join("gen09.md");
    fs::write(&plan_file, GEN09_V31_PLAN).unwrap();
    let (st, imp) = post_json(
        port,
        "/api/project/import-plan",
        &json!({ "plan_path": plan_file.to_string_lossy() }),
    );
    assert_eq!(st, 200, "import-plan failed: {imp}");
    let active_ws = std::path::PathBuf::from(imp["state"]["workspace_dir"].as_str().unwrap());

    // Reject non-audio file honestly with HTTP 400
    let bad_file = ext_dir.join("invalid.txt");
    fs::write(&bad_file, b"not audio").unwrap();
    let (st_bad, _) = post_json(
        port,
        "/api/audio/bgm-candidate/import",
        &json!({ "src_path": bad_file.to_string_lossy() }),
    );
    assert_eq!(st_bad, 400);

    // Import 4 Chapter BGM candidates via POST /api/audio/bgm-candidate/import
    let mut cand_ids = Vec::new();
    let mut cand_paths = Vec::new();
    for i in 0..4u64 {
        let wav = ext_dir.join(format!("bgm_draft_{i}.wav"));
        write_bgm_wav(&wav, 261.63 + (i as f64) * 40.0);
        let (st, resp) = post_json(
            port,
            "/api/audio/bgm-candidate/import",
            &json!({
                "src_path": wav.to_string_lossy(),
                "label": format!("Orchestral Draft #{}", i + 1),
                "seed": 4200 + i,
                "prompt": format!("Solemn cello and daegum draft #{i}"),
                "structure": "intro-theme-outro",
                "duration_sec": 60
            }),
        );
        assert_eq!(st, 200, "bgm import #{i} failed: {resp}");
        let cid = resp["candidate"]["id"].as_str().unwrap().to_string();
        let rel = resp["candidate"]["audio"]["path"].as_str().unwrap().to_string();
        assert!(rel.starts_with("audio/bgm/bgm_cand_"));
        assert!(active_ws.join(&rel).is_file());
        cand_ids.push(cid);
        cand_paths.push(rel);
    }

    // Select candidate #2
    let (st, sel2) = post_json(
        port,
        "/api/audio/bgm-candidate/select",
        &json!({ "candidate_id": cand_ids[1] }),
    );
    assert_eq!(st, 200, "select #2 failed: {sel2}");
    assert_eq!(
        sel2["state"]["project"]["chapter"]["selected_bgm_candidate_id"],
        cand_ids[1]
    );
    assert_eq!(
        sel2["state"]["project"]["chapter"]["bgm_candidates"]
            .as_array()
            .unwrap()
            .len(),
        4
    );

    // Media streaming serves the imported WAV candidate cleanly
    let media_res = send_http(
        port,
        "GET",
        &format!("/api/media/{}", cand_paths[1]),
        &[],
        &[],
    );
    assert_eq!(media_res.status, 200);
    assert!(media_res.body.len() > 44);
    assert_eq!(&media_res.body[..4], b"RIFF");

    // Select candidate #4, then Undo back to #2 — all 4 WAVs stay intact
    let (st, sel4) = post_json(
        port,
        "/api/audio/bgm-candidate/select",
        &json!({ "candidate_id": cand_ids[3] }),
    );
    assert_eq!(st, 200, "select #4 failed: {sel4}");
    assert_eq!(
        sel4["state"]["project"]["chapter"]["selected_bgm_candidate_id"],
        cand_ids[3]
    );

    let (st, undone) = post_json(port, "/api/undo", &json!({}));
    assert_eq!(st, 200, "undo failed: {undone}");
    assert_eq!(
        undone["state"]["project"]["chapter"]["selected_bgm_candidate_id"],
        cand_ids[1]
    );
    for rel in &cand_paths {
        assert!(
            active_ws.join(rel).is_file(),
            "candidate file must remain on disk"
        );
    }

    // Unknown candidate_id returns HTTP 400
    let (st_unknown, _) = post_json(
        port,
        "/api/audio/bgm-candidate/select",
        &json!({ "candidate_id": "nonexistent_bgm" }),
    );
    assert_eq!(st_unknown, 400);

    // Embedded Web Studio UI assets expose Chapter BGM candidate player and selector
    let js_res = send_http(port, "GET", "/app.js", &[], &[]);
    assert_eq!(js_res.status, 200);
    let js_body = String::from_utf8_lossy(&js_res.body);
    for needle in [
        "renderBgmCandidatesSection",
        "handleBgmCandidateAction",
        "/api/audio/bgm-candidate/import",
        "/api/audio/bgm-candidate/select",
        "bgm-cand-import",
        "bgm-cand-select",
        "<audio controls",
    ] {
        assert!(js_body.contains(needle), "missing '{needle}' in /app.js");
    }

    srv.shutdown();
    std::env::remove_var(CONFIG_DIR_ENV);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg_dir);
    let _ = fs::remove_dir_all(&ext_dir);
}

#[test]
fn web_api_bgm_regions_set_and_state_exposes_multi_piece_fields() {
    let _g = serial_guard();
    let ws = scratch_dir("v_bgm_regions_ws");
    let cfg_dir = scratch_dir("v_bgm_regions_cfg");
    let ext_dir = scratch_dir("v_bgm_regions_ext");
    std::env::set_var(CONFIG_DIR_ENV, &cfg_dir);

    let mut srv = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        auto_port_fallback: true,
        lang_override: Some("en".to_string()),
        demo: false,
    })
    .expect("start web server");
    let port = srv.port();

    let plan_file = ws.join("gen09.md");
    fs::write(&plan_file, GEN09_V31_PLAN).unwrap();
    let (st, imp) = post_json(
        port,
        "/api/project/import-plan",
        &json!({ "plan_path": plan_file.to_string_lossy() }),
    );
    assert_eq!(st, 200, "import-plan failed: {imp}");

    let shot_ids: Vec<String> = imp["state"]["project"]["chapter"]["shot_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert!(shot_ids.len() >= 2, "expected at least 2 shots in plan");

    // Import 4 BGM candidates
    let mut cand_ids = Vec::new();
    for i in 0..4u64 {
        let wav = ext_dir.join(format!("multi_draft_{i}.wav"));
        write_bgm_wav(&wav, 293.66 + (i as f64) * 45.0);
        let (st, resp) = post_json(
            port,
            "/api/audio/bgm-candidate/import",
            &json!({
                "src_path": wav.to_string_lossy(),
                "label": format!("Piece Song #{}", i + 1),
                "seed": 8000 + i,
                "duration_sec": 30
            }),
        );
        assert_eq!(st, 200, "import candidate #{i} failed: {resp}");
        cand_ids.push(resp["candidate"]["id"].as_str().unwrap().to_string());
    }

    // 1. POST /api/audio/bgm-regions/set with PlanObject { main_candidate_id, regions }
    let (st, set_resp) = post_json(
        port,
        "/api/audio/bgm-regions/set",
        &json!({
            "main_candidate_id": cand_ids[0],
            "regions": [
                {
                    "id": "opening_piece",
                    "candidate_id": cand_ids[0],
                    "start": { "shot_id": shot_ids[0], "offset_frames": 0 },
                    "source_in_ms": 200,
                    "source_out_ms": 1200,
                    "fade_in_ms": 500,
                    "fade_out_ms": 800,
                    "gain_db": -5.0,
                    "duck_db": -12.0
                },
                {
                    "id": "second_piece",
                    "candidate_id": cand_ids[2],
                    "start": { "shot_id": shot_ids[1], "offset_frames": 0 },
                    "end": { "shot_id": shot_ids[1], "offset_frames": 24 },
                    "source_in_ms": 0,
                    "source_out_ms": 1000
                }
            ]
        }),
    );
    assert_eq!(st, 200, "bgm-regions/set failed: {set_resp}");
    assert_eq!(set_resp["region_count"], 2);

    // 2. GET /api/state exposes bgm_regions with candidate_id and source_out_ms + all 4 candidates intact
    let (st_get, state_json) = get_json(port, "/api/state");
    assert_eq!(st_get, 200);
    let ch = &state_json["project"]["chapter"];
    assert_eq!(ch["selected_bgm_candidate_id"], cand_ids[0]);
    assert_eq!(ch["bgm_candidates"].as_array().unwrap().len(), 4);
    let regions = ch["bgm_regions"].as_array().unwrap();
    assert_eq!(regions.len(), 2);
    assert_eq!(regions[0]["id"], "opening_piece");
    assert_eq!(regions[0]["candidate_id"], cand_ids[0]);
    assert_eq!(regions[0]["source_in_ms"], 200);
    assert_eq!(regions[0]["source_out_ms"], 1200);
    assert_eq!(regions[1]["id"], "second_piece");
    assert_eq!(regions[1]["candidate_id"], cand_ids[2]);
    assert_eq!(regions[1]["source_out_ms"], 1000);

    // 3. Bare JSON array format is also accepted, and Undo restores previous 2-piece plan
    let (st_arr, arr_resp) = post_json(
        port,
        "/api/audio/bgm-regions/set",
        &json!([
            {
                "id": "single_array_piece",
                "candidate_id": cand_ids[3],
                "start": { "shot_id": shot_ids[0], "offset_frames": 0 },
                "source_in_ms": 0,
                "source_out_ms": 900
            }
        ]),
    );
    assert_eq!(st_arr, 200, "array bgm-regions/set failed: {arr_resp}");
    assert_eq!(arr_resp["region_count"], 1);

    let (st_undo, undo_resp) = post_json(port, "/api/undo", &json!({}));
    assert_eq!(st_undo, 200);
    assert_eq!(
        undo_resp["state"]["project"]["chapter"]["bgm_regions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // 4. Reject invalid source_out_ms <= source_in_ms with HTTP 400
    let (st_bad, _) = post_json(
        port,
        "/api/audio/bgm-regions/set",
        &json!([
            {
                "id": "bad_trim",
                "candidate_id": cand_ids[0],
                "start": { "shot_id": shot_ids[0], "offset_frames": 0 },
                "source_in_ms": 1500,
                "source_out_ms": 1000
            }
        ]),
    );
    assert_eq!(st_bad, 400);

    // 5. Embedded /app.js includes Main Track labels and active bgm_regions timeline rendering
    let js_res = send_http(port, "GET", "/app.js", &[], &[]);
    assert_eq!(js_res.status, 200);
    let js_body = String::from_utf8_lossy(&js_res.body);
    for needle in [
        "Main Track",
        "audio.bgm_main_track",
        "audio.bgm_regions_title",
        "source_out_ms",
        "candidate_id",
    ] {
        assert!(js_body.contains(needle), "missing '{needle}' in /app.js");
    }

    srv.shutdown();
    std::env::remove_var(CONFIG_DIR_ENV);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg_dir);
    let _ = fs::remove_dir_all(&ext_dir);
}
