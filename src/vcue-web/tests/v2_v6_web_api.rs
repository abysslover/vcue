//! End-to-end localhost HTTP API tests for:
//! - V6: `POST /api/character/import-view` accepting `"face"` view angle (no HTTP 400!)
//! - V2: `POST /api/shots/first-frame/{import,select,approve,mode}` with Undo & persistence

#[allow(dead_code)]
mod common;

use common::{post_json, scratch_dir, serial_guard, GEN09_V31_PLAN};
use serde_json::json;
use std::fs;
use vcue_gui_primitives::prefs::CONFIG_DIR_ENV;
use vcue_splice::{synthesize_keyframe_png, SynthTierStyle};
use vcue_web::{start_web_server, WebServerConfig};

#[test]
fn web_api_v6_face_slot_and_v2_first_frame_routes() {
    let _g = serial_guard();
    let ws = scratch_dir("v2_v6_web_ws");
    let cfg_dir = scratch_dir("v2_v6_web_cfg");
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

    // Seed project via Genesis 9 plan import
    let plan_file = ws.join("gen09.md");
    fs::write(&plan_file, GEN09_V31_PLAN).unwrap();
    let (st, imp) = post_json(
        port,
        "/api/project/import-plan",
        &json!({ "plan_path": plan_file.to_string_lossy() }),
    );
    assert_eq!(st, 200, "import-plan failed: {imp}");
    let shot_id = imp["state"]["project"]["shots"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Create real PNG fixtures
    let ext_dir = scratch_dir("v2_v6_web_ext");
    let face_png = ext_dir.join("noah_face.png");
    let kf1_png = ext_dir.join("kf1.png");
    let kf2_png = ext_dir.join("kf2.png");
    synthesize_keyframe_png(&face_png, 64, 64, 11, SynthTierStyle::Standard).unwrap();
    synthesize_keyframe_png(&kf1_png, 64, 64, 22, SynthTierStyle::Standard).unwrap();
    synthesize_keyframe_png(&kf2_png, 64, 64, 33, SynthTierStyle::Standard).unwrap();

    // 1. V6: POST /api/character/import-view with angle="face" MUST succeed (HTTP 200, NOT 400!)
    let (st, r_face) = post_json(
        port,
        "/api/character/import-view",
        &json!({
            "sheet_idx": 0,
            "angle": "face",
            "src_path": face_png.to_string_lossy()
        }),
    );
    assert_eq!(st, 200, "face import-view must not return 400: {r_face}");
    let face_view = &r_face["state"]["project"]["sheets"][0]["views"]["face"];
    assert!(face_view["path"].as_str().unwrap().starts_with("sheets/"));
    assert!(!face_view["sha256"].as_str().unwrap().is_empty());

    // Invalid angle still returns 400 honestly
    let (st_bad, _) = post_json(
        port,
        "/api/character/import-view",
        &json!({
            "sheet_idx": 0,
            "angle": "upside_down",
            "src_path": face_png.to_string_lossy()
        }),
    );
    assert_eq!(st_bad, 400);

    // 2. V2: Import two first-frame candidates -> never auto-approved
    let (st, r_kf1) = post_json(
        port,
        "/api/shots/first-frame/import",
        &json!({ "shot_id": shot_id, "path": kf1_png.to_string_lossy() }),
    );
    assert_eq!(st, 200, "first-frame import #1 failed: {r_kf1}");
    let cand1_id = r_kf1["candidate"]["id"].as_str().unwrap().to_string();
    assert!(r_kf1["state"]["project"]["shots"][0]["approved_first_frame_id"].is_null());
    assert_eq!(
        r_kf1["state"]["project"]["shots"][0]["selected_first_frame_id"],
        cand1_id
    );

    let (st, r_kf2) = post_json(
        port,
        "/api/shots/first-frame/import",
        &json!({ "shot_id": shot_id, "path": kf2_png.to_string_lossy() }),
    );
    assert_eq!(st, 200, "first-frame import #2 failed: {r_kf2}");
    let cand2_id = r_kf2["candidate"]["id"].as_str().unwrap().to_string();
    assert_ne!(cand1_id, cand2_id);
    assert_eq!(
        r_kf2["state"]["project"]["shots"][0]["first_frames"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // 3. Select candidate 1, then approve candidate 1
    let (st, r_sel) = post_json(
        port,
        "/api/shots/first-frame/select",
        &json!({ "shot_id": shot_id, "candidate_id": cand1_id }),
    );
    assert_eq!(st, 200, "first-frame select failed: {r_sel}");
    assert_eq!(
        r_sel["state"]["project"]["shots"][0]["selected_first_frame_id"],
        cand1_id
    );
    assert!(r_sel["state"]["project"]["shots"][0]["approved_first_frame_id"].is_null());

    let (st, r_app) = post_json(
        port,
        "/api/shots/first-frame/approve",
        &json!({ "shot_id": shot_id, "candidate_id": cand1_id }),
    );
    assert_eq!(st, 200, "first-frame approve failed: {r_app}");
    assert_eq!(
        r_app["state"]["project"]["shots"][0]["approved_first_frame_id"],
        cand1_id
    );
    assert_eq!(r_app["state"]["project"]["shots"][0]["no_first_frame"], false);

    // 4. Toggle text-only mode (no_first_frame = true), then undo back to false
    let (st, r_mode) = post_json(
        port,
        "/api/shots/first-frame/mode",
        &json!({ "shot_id": shot_id, "no_first_frame": true }),
    );
    assert_eq!(st, 200, "first-frame mode failed: {r_mode}");
    assert_eq!(r_mode["state"]["project"]["shots"][0]["no_first_frame"], true);

    let (st, r_undo) = post_json(port, "/api/undo", &json!({}));
    assert_eq!(st, 200, "undo failed: {r_undo}");
    assert_eq!(r_undo["state"]["project"]["shots"][0]["no_first_frame"], false);

    srv.shutdown();
    std::env::remove_var(CONFIG_DIR_ENV);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg_dir);
    let _ = fs::remove_dir_all(&ext_dir);
}
