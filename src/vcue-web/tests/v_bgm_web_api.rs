//! End-to-end localhost HTTP API tests for V-BGM1 Chapter BGM Candidates:
//! - `POST /api/audio/bgm-candidate/import` (4 non-destructive drafts + invalid rejection)
//! - `POST /api/audio/bgm-candidate/select` (switching + Undo + media streaming)
//! - Embedded UI `/app.js` exposes BGM candidate player and selector controls

#[allow(dead_code)]
mod common;

use common::{post_json, scratch_dir, send_http, serial_guard, GEN09_V31_PLAN};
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
