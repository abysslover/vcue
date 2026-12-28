//! End-to-end localhost HTTP API tests for:
//! - V6: `POST /api/character/import-view` accepting `"face"` view angle (no HTTP 400!)
//! - V2: `POST /api/shots/first-frame/{import,select,approve,mode}` with Undo & persistence

#[allow(dead_code)]
mod common;

use common::{post_json, scratch_dir, send_http, serial_guard, GEN09_V31_PLAN};
use serde_json::json;
use std::fs;
use vcue_gui_primitives::prefs::CONFIG_DIR_ENV;
use vcue_splice::{
    synthesize_keyframe_png, synthesize_shot_mp4, SynthTierStyle, SynthVisualSpec,
};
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

    // 5. Embedded Web Studio UI assets expose First Frame visual picker & controls (Item 1)
    let js_res = send_http(port, "GET", "/app.js", &[], &[]);
    assert_eq!(js_res.status, 200);
    let js_body = String::from_utf8_lossy(&js_res.body);
    for needle in [
        "renderFirstFrameSection",
        "/api/shots/first-frame/import",
        "/api/shots/first-frame/select",
        "/api/shots/first-frame/approve",
        "/api/shots/first-frame/mode",
    ] {
        assert!(js_body.contains(needle), "missing {needle} in /app.js");
    }

    // 6. Item 2: Web bypass CLOSED — unapproved Highlight shot (shot_idx=1) is REFUSED by BOTH
    //    /api/video/mock-shot AND /api/video/batch-tier with HTTP 400 (Draft still allowed!)
    let (st_hi_block, r_hi_block) = post_json(
        port,
        "/api/video/mock-shot",
        &json!({ "shot_idx": 1, "tier": "Highlight" }),
    );
    assert_eq!(st_hi_block, 400, "Highlight mock-shot must refuse without approved first frame: {r_hi_block}");

    let (st_batch_block, r_batch_block) = post_json(
        port,
        "/api/video/batch-tier",
        &json!({ "tier": "Highlight" }),
    );
    assert_eq!(st_batch_block, 400, "Highlight batch-tier must refuse without approved first frame: {r_batch_block}");

    // Draft mock-shot is still allowed without approved first frame
    let (st_draft, r_draft) = post_json(
        port,
        "/api/video/mock-shot",
        &json!({ "shot_idx": 1, "tier": "Draft" }),
    );
    assert_eq!(st_draft, 200, "Draft mock-shot must succeed: {r_draft}");

    // 7. Item 5: Imported external MP4 take records approved first-frame SHA -> Fresh -> NeedsRefresh -> Fresh
    // First generate mock voice for shot 0's line so shot 0 has no missing-audio reason
    let (st_v, _) = post_json(port, "/api/line/mock-voice", &json!({ "line_idx": 0 }));
    assert_eq!(st_v, 200);

    let ext_mp4 = ext_dir.join("external_take.mp4");
    let spec = SynthVisualSpec::new(
        160,
        90,
        24,
        24,
        777,
        SynthTierStyle::Highlight,
        "ext".to_string(),
    );
    synthesize_shot_mp4(&ext_mp4, &spec).expect("synth ext mp4");

    let (st_imp_vid, r_imp_vid) = post_json(
        port,
        "/api/video/import",
        &json!({ "shot_idx": 0, "src_path": ext_mp4.to_string_lossy() }),
    );
    assert_eq!(st_imp_vid, 200, "video import failed: {r_imp_vid}");
    assert_eq!(
        r_imp_vid["state"]["change_impact"]["shot_statuses"][&shot_id]["status"],
        "fresh",
        "imported video take matching approved first frame must be fresh: {}",
        r_imp_vid["state"]["change_impact"]["shot_statuses"][&shot_id]
    );

    // Switch approved first frame to cand2 -> flips to needs_refresh ("first frame changed")
    let (st_app2, r_app2) = post_json(
        port,
        "/api/shots/first-frame/approve",
        &json!({ "shot_id": shot_id, "candidate_id": cand2_id }),
    );
    assert_eq!(st_app2, 200);
    let st_after_switch = &r_app2["state"]["change_impact"]["shot_statuses"][&shot_id];
    assert_eq!(st_after_switch["status"], "needs_refresh", "got: {st_after_switch}");
    assert!(
        st_after_switch["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r.as_str().unwrap_or("").contains("first frame changed")),
        "expected 'first frame changed' reason: {st_after_switch}"
    );

    // Revert approved first frame back to cand1 -> returns to fresh!
    let (st_app1, r_app1) = post_json(
        port,
        "/api/shots/first-frame/approve",
        &json!({ "shot_id": shot_id, "candidate_id": cand1_id }),
    );
    assert_eq!(st_app1, 200);
    assert_eq!(
        r_app1["state"]["change_impact"]["shot_statuses"][&shot_id]["status"],
        "fresh"
    );

    srv.shutdown();
    std::env::remove_var(CONFIG_DIR_ENV);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg_dir);
    let _ = fs::remove_dir_all(&ext_dir);
}
