//! Real localhost TCP end-to-end tests for `vcue-web`:
//! - Embedded UI shell (`GET /`, `/app.css`, `/app.js`) & Start Screen state
//! - Localhost `Host`/`Origin` CSRF guard & corrupt project save-block
//! - Genesis 9 v3.1 Markdown plan import (5 shots, 4 characters, 8 lines) + symlink path verbatim
//!   memory + `/api/fs/list` + `/api/project/reload-plan`
//! - Shot/Character/Line CRUD + persistent Undo/Redo + Language switch `en <-> ko` + Theme
//! - Mock Voice/BGM/Video + `/api/media/*` `206 Partial Content` Range + `403` traversal guard
//! - 4-step Repair (anchors -> splice -> blocked adopt -> seam-check + ack -> adopt -> approve)
//! - `DraftPreview` export pass + `FinalMaster` strict mock block + non-clobber external import

mod common;

use common::{
    get_json, post_json, scratch_dir, send_http, serial_guard, write_test_wav, GEN09_V31_PLAN,
};
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use vcue_gui_primitives::prefs::CONFIG_DIR_ENV;
use vcue_model::PROJECT_V4_FILENAME;
use vcue_splice::{synthesize_keyframe_png, synthesize_shot_mp4, SynthTierStyle, SynthVisualSpec};
use vcue_web::{start_web_server, WebServerConfig};

#[test]
fn web_api_start_screen_plan_import_crud_undo_lang_and_security() {
    let _g = serial_guard();
    let ws = scratch_dir("crud_ws");
    let cfg_dir = scratch_dir("crud_cfg");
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

    // 1. Static embedded UI shell
    let html = send_http(port, "GET", "/", &[], &[]);
    assert_eq!(html.status, 200);
    assert!(html
        .header("content-type")
        .unwrap_or("")
        .starts_with("text/html"));
    let css = send_http(port, "GET", "/app.css", &[], &[]);
    assert_eq!(css.status, 200);
    assert!(css
        .header("content-type")
        .unwrap_or("")
        .starts_with("text/css"));
    let js = send_http(port, "GET", "/app.js", &[], &[]);
    assert_eq!(js.status, 200);
    assert!(js
        .header("content-type")
        .unwrap_or("")
        .starts_with("application/javascript"));

    // 2. Host & Origin CSRF guards
    let bad_host = send_http(port, "GET", "/api/state", &[("Host", "evil.example:80")], &[]);
    assert_eq!(bad_host.status, 403);
    let bad_origin = send_http(
        port,
        "POST",
        "/api/theme",
        &[
            ("Origin", "http://evil.example"),
            ("Content-Type", "application/json"),
        ],
        br#"{"theme":"light"}"#,
    );
    assert_eq!(bad_origin.status, 403);

    // 3. Start Screen state on empty workspace
    let (st, state0) = get_json(port, "/api/state");
    assert_eq!(st, 200);
    assert_eq!(state0["missing_project"], true);
    assert_eq!(state0["project_loaded"], false);
    assert_eq!(state0["load_errors"].as_array().unwrap().len(), 0);
    assert_eq!(state0["lang"]["code"], "en");
    assert_eq!(state0["model_catalog_summary"]["allow_live_gpu"], false);

    // 4. Corrupt vcue_project.json blocks save and reports honest load_errors
    let corrupt_dir = scratch_dir("corrupt_proj");
    fs::write(corrupt_dir.join(PROJECT_V4_FILENAME), b"{ broken json").unwrap();
    let (st, open_corrupt) = post_json(
        port,
        "/api/project/open",
        &json!({ "dir": corrupt_dir.to_string_lossy() }),
    );
    assert_eq!(st, 200);
    assert_eq!(open_corrupt["state"]["project_loaded"], false);
    assert_eq!(open_corrupt["state"]["missing_project"], false);
    assert!(!open_corrupt["state"]["load_errors"]
        .as_array()
        .unwrap()
        .is_empty());
    let (st_add_err, _) = post_json(port, "/api/shot/add", &json!({ "title": "Blocked" }));
    assert_eq!(st_add_err, 400);

    // Switch back to empty workspace before importing plan
    let (st, _) = post_json(
        port,
        "/api/project/open",
        &json!({ "dir": ws.to_string_lossy() }),
    );
    assert_eq!(st, 200);

    // 5. Genesis 9 v3.1 import through a symlinked mount dir (verifying verbatim path memory)
    let real_plans = scratch_dir("real_plans");
    let plan_file = real_plans.join("genesis_ch09_v31.md");
    fs::write(&plan_file, GEN09_V31_PLAN).unwrap();
    let link_mount = scratch_dir("sym_mount").join("cloud_drive_link");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real_plans, &link_mount).expect("create symlink");
    let verbatim_plan_path = if link_mount.exists() {
        link_mount.join("genesis_ch09_v31.md")
    } else {
        plan_file.clone()
    };
    let verbatim_str = verbatim_plan_path.to_string_lossy().to_string();

    let (st, imp_resp) = post_json(
        port,
        "/api/project/import-plan",
        &json!({ "plan_path": verbatim_str }),
    );
    assert_eq!(st, 200, "import-plan failed: {imp_resp}");
    assert_eq!(imp_resp["ok"], true);
    let imp_state = &imp_resp["state"];
    assert_eq!(imp_state["project_loaded"], true);
    assert_eq!(imp_state["missing_project"], false);
    assert_eq!(imp_state["project"]["shots"].as_array().unwrap().len(), 5);
    assert_eq!(imp_state["project"]["sheets"].as_array().unwrap().len(), 4);
    assert_eq!(imp_state["project"]["lines"].as_array().unwrap().len(), 8);
    assert_eq!(imp_state["source_plan_path"], verbatim_str);
    assert_eq!(imp_state["prefs"]["last_plan_path"], verbatim_str);
    assert_eq!(
        imp_state["prefs"]["last_plan_dir"],
        verbatim_plan_path.parent().unwrap().to_string_lossy().as_ref()
    );
    assert!(imp_state["prefs"]["recent_plans"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str() == Some(verbatim_str.as_str())));

    // /api/fs/list?kind=plan should start at last_plan_dir verbatim and show the .md file
    let (st, fs_list) = get_json(port, "/api/fs/list?kind=plan");
    assert_eq!(st, 200);
    assert_eq!(
        fs_list["current_dir"],
        verbatim_plan_path.parent().unwrap().to_string_lossy().as_ref()
    );
    assert!(fs_list["files"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["name"] == "genesis_ch09_v31.md"));

    // 6. Shot CRUD + Undo / Redo
    let (st, r) = post_json(
        port,
        "/api/shot/add",
        &json!({ "title": "Epilogue Shot", "duration_frames": 96, "tier": "Highlight", "notes": "Sunset pan" }),
    );
    assert_eq!(st, 200);
    assert_eq!(r["state"]["project"]["shots"].as_array().unwrap().len(), 6);
    assert!(r["state"]["undo_count"].as_u64().unwrap() >= 1);

    let (st, r) = post_json(
        port,
        "/api/shot/update",
        &json!({ "shot_idx": 5, "title": "Epilogue Updated", "duration_frames": 72, "target_tier": "Draft" }),
    );
    assert_eq!(st, 200);
    assert_eq!(r["state"]["project"]["shots"][5]["title"], "Epilogue Updated");
    assert_eq!(r["state"]["project"]["shots"][5]["duration_frames"], 72);

    let (st, r) = post_json(port, "/api/shot/move", &json!({ "from_idx": 5, "to_idx": 0 }));
    assert_eq!(st, 200);
    assert_eq!(r["state"]["project"]["shots"][0]["title"], "Epilogue Updated");

    let (st, r) = post_json(port, "/api/undo", &json!({}));
    assert_eq!(st, 200);
    assert_eq!(r["state"]["project"]["shots"][5]["title"], "Epilogue Updated");
    assert_eq!(r["state"]["redo_count"], 1);

    let (st, r) = post_json(port, "/api/redo", &json!({}));
    assert_eq!(st, 200);
    assert_eq!(r["state"]["project"]["shots"][0]["title"], "Epilogue Updated");

    let (st, r) = post_json(port, "/api/shot/delete", &json!({ "shot_idx": 0 }));
    assert_eq!(st, 200);
    assert_eq!(r["state"]["project"]["shots"].as_array().unwrap().len(), 5);

    // 7. Character & Line CRUD
    let (st, r) = post_json(
        port,
        "/api/character/add",
        &json!({ "name": "Dove", "notes": "White olive-branch dove" }),
    );
    assert_eq!(st, 200);
    assert_eq!(r["state"]["project"]["sheets"].as_array().unwrap().len(), 5);

    let (st, r) = post_json(
        port,
        "/api/character/update",
        &json!({ "sheet_idx": 4, "name": "White Dove", "notes": "Olive leaf" }),
    );
    assert_eq!(st, 200);
    assert_eq!(r["state"]["project"]["sheets"][4]["character_id"], "White Dove");

    let (st, r) = post_json(
        port,
        "/api/line/add",
        &json!({ "speaker": "Noah", "text": "Peace returns.", "assign_shot_idx": 0 }),
    );
    assert_eq!(st, 200);
    assert_eq!(r["state"]["project"]["lines"].as_array().unwrap().len(), 9);

    let (st, r) = post_json(
        port,
        "/api/line/offset",
        &json!({ "shot_idx": 0, "line_idx": 8, "offset_frames": 30 }),
    );
    assert_eq!(st, 200);
    assert_eq!(r["ok"], true);

    let (st, r) = post_json(
        port,
        "/api/line/assign",
        &json!({ "shot_idx": 0, "line_idx": 8, "assign": false }),
    );
    assert_eq!(st, 200);
    assert!(!r["state"]["unassigned_line_ids"].as_array().unwrap().is_empty());

    let (st, r) = post_json(port, "/api/line/delete", &json!({ "line_idx": 8 }));
    assert_eq!(st, 200);
    assert_eq!(r["state"]["project"]["lines"].as_array().unwrap().len(), 8);

    // 8. Language switch en <-> ko & Theme switch
    let (st, r_ko) = post_json(port, "/api/lang", &json!({ "code": "ko" }));
    assert_eq!(st, 200);
    assert_eq!(r_ko["state"]["lang"]["code"], "ko");
    assert_eq!(r_ko["state"]["lang"]["label"], "한국어");

    let (st, r_en) = post_json(port, "/api/lang", &json!({ "code": "en" }));
    assert_eq!(st, 200);
    assert_eq!(r_en["state"]["lang"]["code"], "en");
    // Localized impact reasons in English mode must not leak raw Korean prefixes
    for reason in r_en["state"]["change_impact"]["reasons"].as_array().unwrap() {
        let s = reason.as_str().unwrap_or("");
        assert!(
            !s.starts_with("대사 음성 누락:"),
            "English mode leaked raw Korean impact reason: {s}"
        );
    }

    let (st, r_theme) = post_json(port, "/api/theme", &json!({ "theme": "light" }));
    assert_eq!(st, 200);
    assert_eq!(r_theme["state"]["theme"], "light");

    // 9. Reload plan with Undo
    let (st, r_reload) = post_json(port, "/api/project/reload-plan", &json!({}));
    assert_eq!(st, 200);
    assert_eq!(r_reload["state"]["project"]["shots"].as_array().unwrap().len(), 5);

    srv.shutdown();
}

#[test]
fn web_api_media_range_guard_repair_and_export_gates() {
    let _g = serial_guard();
    let ws = scratch_dir("media_ws");
    let cfg_dir = scratch_dir("media_cfg");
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

    // Create a clean blank project (1 shot, 1 line) and trim shot to 72 frames for fast ffmpeg E2E
    let (st, created) = post_json(
        port,
        "/api/project/new",
        &json!({ "title": "Repair & Export E2E" }),
    );
    assert_eq!(st, 200);
    let proj_dir = PathBuf::from(created["state"]["workspace_dir"].as_str().unwrap());

    let (st, _) = post_json(
        port,
        "/api/shot/update",
        &json!({ "shot_idx": 0, "duration_frames": 72, "target_tier": "Draft" }),
    );
    assert_eq!(st, 200);

    // Non-clobber external WAV import: two different files with same basename `voice.wav`
    let ext1 = scratch_dir("ext_wav1").join("voice.wav");
    let ext2 = scratch_dir("ext_wav2").join("voice.wav");
    write_test_wav(&ext1, 440.0);
    write_test_wav(&ext2, 660.0);

    let (st, r1) = post_json(
        port,
        "/api/line/import-wav",
        &json!({ "line_idx": 0, "src_path": ext1.to_string_lossy() }),
    );
    assert_eq!(st, 200, "import wav 1 failed: {r1}");
    let path1 = r1["state"]["project"]["lines"][0]["audio"]["path"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(path1, "audio/voice.wav");

    let (st, r2) = post_json(
        port,
        "/api/line/import-wav",
        &json!({ "line_idx": 0, "src_path": ext2.to_string_lossy() }),
    );
    assert_eq!(st, 200, "import wav 2 failed: {r2}");
    let path2 = r2["state"]["project"]["lines"][0]["audio"]["path"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(path1, path2, "second import must allocate unique _imp_ name");
    assert!(path2.contains("_imp_"));
    assert!(proj_dir.join(&path1).is_file(), "original imported file must remain intact");

    // Generate Mock Voice, Mock BGM, and Mock Shot Video
    let (st, r_voice) = post_json(port, "/api/line/mock-voice", &json!({ "line_idx": 0 }));
    assert_eq!(st, 200, "mock-voice failed: {r_voice}");

    let (st, r_bgm) = post_json(port, "/api/bgm/mock", &json!({}));
    assert_eq!(st, 200, "bgm mock failed: {r_bgm}");

    // V2 gate: Standard tier is blocked without first frame, while Draft tier proceeds cleanly
    let (st_blocked, _) = post_json(
        port,
        "/api/video/mock-shot",
        &json!({ "shot_idx": 0, "tier": "Standard" }),
    );
    assert_eq!(st_blocked, 400, "Standard mock-shot must block without first frame or text-only");

    let (st, r_vid) = post_json(port, "/api/video/mock-shot", &json!({ "shot_idx": 0 }));
    assert_eq!(st, 200, "Draft mock-shot failed: {r_vid}");
    let take_rel = r_vid["state"]["project"]["takes"][0]["video"]["path"]
        .as_str()
        .unwrap()
        .to_string();
    let take_abs = proj_dir.join(&take_rel);
    assert!(take_abs.is_file());
    let disk_bytes = fs::read(&take_abs).unwrap();
    assert!(disk_bytes.len() > 128);

    // /api/media/* 200 + 206 Partial Content Range streaming
    let full = send_http(port, "GET", &format!("/api/media/{take_rel}"), &[], &[]);
    assert_eq!(full.status, 200);
    assert_eq!(full.header("content-type"), Some("video/mp4"));
    assert_eq!(full.header("accept-ranges"), Some("bytes"));
    assert_eq!(full.body.len(), disk_bytes.len());

    let partial = send_http(
        port,
        "GET",
        &format!("/api/media/{take_rel}"),
        &[("Range", "bytes=0-63")],
        &[],
    );
    assert_eq!(partial.status, 206);
    assert_eq!(
        partial.header("content-range"),
        Some(format!("bytes 0-63/{}", disk_bytes.len()).as_str())
    );
    assert_eq!(partial.body.as_slice(), &disk_bytes[..64]);

    // /api/media/* strict 403 traversal guard
    let trav1 = send_http(port, "GET", "/api/media/../vcue_project.json", &[], &[]);
    assert_eq!(trav1.status, 403);
    let trav2 = send_http(port, "GET", "/api/media/%2e%2e/%2e%2e/etc/passwd", &[], &[]);
    assert_eq!(trav2.status, 403);

    // 4-step Frame-Anchored Repair flow
    let (st, r_anc) = post_json(
        port,
        "/api/repair/anchors",
        &json!({ "shot_idx": 0, "defect_start": 24, "defect_end": 44 }),
    );
    assert_eq!(st, 200, "repair/anchors failed: {r_anc}");
    let before_list = r_anc["anchors"]["before"].as_array().unwrap();
    let after_list = r_anc["anchors"]["after"].as_array().unwrap();
    assert!(!before_list.is_empty());
    assert!(!after_list.is_empty());
    let anc_url = before_list[0]["url"].as_str().unwrap();
    let anc_png = send_http(port, "GET", anc_url, &[], &[]);
    assert_eq!(anc_png.status, 200);
    assert_eq!(anc_png.header("content-type"), Some("image/png"));

    let before_anchor = r_anc["anchors"]["recommended_before"]
        .as_u64()
        .unwrap_or(18);
    let after_anchor = r_anc["anchors"]["recommended_after"]
        .as_u64()
        .unwrap_or(50);

    let (st, r_spl) = post_json(
        port,
        "/api/repair/splice",
        &json!({
            "shot_idx": 0,
            "defect_start": 24,
            "defect_end": 44,
            "before_anchor": before_anchor,
            "after_anchor": after_anchor,
            "keep_after": true,
            "instruction": "Fix hand tremor",
            "mock_bridge": true
        }),
    );
    assert_eq!(st, 200, "repair/splice failed: {r_spl}");
    let repair_id = r_spl["report"]["repair_id"].as_str().unwrap().to_string();
    let cand_take_id = r_spl["report"]["candidate_take_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Adopt MUST be blocked before seam review!
    let (st_blocked, _) = post_json(
        port,
        "/api/repair/adopt",
        &json!({ "shot_idx": 0, "repair_id": repair_id, "take_id": cand_take_id }),
    );
    assert_eq!(st_blocked, 400, "adopt must be blocked before seam review");

    // Review before & after seams + acknowledge warning if seam failed
    let (st, _) = post_json(
        port,
        "/api/repair/seam-check",
        &json!({ "repair_id": repair_id, "take_id": cand_take_id, "which": "before" }),
    );
    assert_eq!(st, 200);
    let (st, _) = post_json(
        port,
        "/api/repair/seam-check",
        &json!({ "repair_id": repair_id, "take_id": cand_take_id, "which": "after" }),
    );
    assert_eq!(st, 200);
    let (st, _) = post_json(
        port,
        "/api/repair/ack-warning",
        &json!({ "repair_id": repair_id, "take_id": cand_take_id }),
    );
    assert_eq!(st, 200);

    let (st, r_adopt) = post_json(
        port,
        "/api/repair/adopt",
        &json!({ "shot_idx": 0, "repair_id": repair_id, "take_id": cand_take_id }),
    );
    assert_eq!(st, 200, "adopt after seam-check+ack failed: {r_adopt}");
    assert_eq!(
        r_adopt["state"]["project"]["shots"][0]["selected_take_id"],
        cand_take_id
    );

    let (st, r_app) = post_json(port, "/api/video/approve", &json!({ "shot_idx": 0 }));
    assert_eq!(st, 200);
    assert_eq!(
        r_app["state"]["project"]["shots"][0]["approved_take_id"],
        cand_take_id
    );

    // DraftPreview export MUST pass and produce streamable MP4
    let (st, r_draft) = post_json(port, "/api/export/draft", &json!({}));
    assert_eq!(st, 200, "DraftPreview export failed: {r_draft}");
    assert_eq!(r_draft["report"]["verified_ok"], true);
    let draft_url = r_draft["media_url"].as_str().unwrap();
    let draft_head = send_http(port, "HEAD", draft_url, &[], &[]);
    assert_eq!(draft_head.status, 200);
    assert_eq!(draft_head.header("content-type"), Some("video/mp4"));

    // FinalMaster export MUST be strictly blocked due to mock takes/voice/BGM
    let (st_final, r_final) = post_json(port, "/api/export/final", &json!({}));
    assert_eq!(st_final, 400, "FinalMaster must block mock assets: {r_final}");
    assert_eq!(r_final["ok"], false);

    // Immutable repair protection: splicing a different defect range forks a new Repair
    let (st, r_fork) = post_json(
        port,
        "/api/repair/splice",
        &json!({
            "shot_idx": 0,
            "defect_start": 20,
            "defect_end": 42,
            "before_anchor": 14,
            "after_anchor": 48,
            "keep_after": true,
            "instruction": "Forked repair range",
            "mock_bridge": true
        }),
    );
    assert_eq!(st, 200, "forked repair/splice failed: {r_fork}");
    let forked_repair_id = r_fork["report"]["repair_id"].as_str().unwrap();
    assert_ne!(forked_repair_id, repair_id, "immutable repair must fork on range change");
    assert_eq!(r_fork["state"]["project"]["repairs"].as_array().unwrap().len(), 2);

    // Demo mode + mock sheet + batch-tier + select-take coverage
    let (st, r_demo) = post_json(port, "/api/project/demo", &json!({}));
    assert_eq!(st, 200);
    assert_eq!(r_demo["state"]["is_demo"], true);
    let (st, r_sh) = post_json(port, "/api/character/mock-sheet", &json!({ "sheet_idx": 0 }));
    assert_eq!(st, 200);
    assert!(r_sh["state"]["project"]["sheets"][0]["views"]["front"].is_object());
    let (st, r_bt) = post_json(port, "/api/video/batch-tier", &json!({ "tier": "Draft" }));
    assert_eq!(st, 200);
    let first_take = r_bt["state"]["project"]["takes"][0]["id"].as_str().unwrap().to_string();
    let (st, _) = post_json(
        port,
        "/api/video/select-take",
        &json!({ "shot_idx": 0, "take_id": first_take }),
    );
    assert_eq!(st, 200);

    srv.shutdown();
}

#[test]
fn web_ui_assets_and_plan_prefs_persist_across_server_restart() {
    let _g = serial_guard();
    let ws = scratch_dir("restart_ws");
    let cfg_dir = scratch_dir("restart_cfg");
    std::env::set_var(CONFIG_DIR_ENV, &cfg_dir);
    let real_plans = scratch_dir("restart_plans");
    let plan_file = real_plans.join("chapter_09.md");
    fs::write(&plan_file, GEN09_V31_PLAN).unwrap();
    let sym_dir = scratch_dir("restart_sym").join("drive_mount");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real_plans, &sym_dir).expect("create symlink");
    let verbatim_plan = if sym_dir.exists() { sym_dir.join("chapter_09.md") } else { plan_file };
    let verbatim_str = verbatim_plan.to_string_lossy().to_string();
    let verbatim_dir = verbatim_plan.parent().unwrap().to_string_lossy().to_string();

    let mut srv1 = start_web_server(WebServerConfig {
        workspace_dir: ws, port: 0, auto_port_fallback: true, lang_override: None, demo: false,
    }).expect("start srv1");
    let p1 = srv1.port();
    let html = String::from_utf8(send_http(p1, "GET", "/", &[], &[]).body).unwrap();
    let css = String::from_utf8(send_http(p1, "GET", "/app.css", &[], &[]).body).unwrap();
    let js = String::from_utf8(send_http(p1, "GET", "/app.js", &[], &[]).body).unwrap();
    let fav = send_http(p1, "GET", "/favicon.ico", &[], &[]);
    assert_eq!(fav.status, 204);
    assert!(html.contains("studio-header") && html.contains("/app.js") && html.contains("rel=\"icon\""));
    assert!(css.contains(".theme-light") && css.contains(".video-shot-strip"));
    assert!(js.contains("renderPlanTab") && js.contains("renderVideoTab") && js.contains("/api/repair/seam-check"));

    let (st, imp) = post_json(p1, "/api/project/import-plan", &json!({ "plan_path": verbatim_str }));
    assert_eq!(st, 200, "import failed: {imp}");
    let created_dir = PathBuf::from(imp["state"]["workspace_dir"].as_str().unwrap());
    srv1.shutdown();

    let mut srv2 = start_web_server(WebServerConfig {
        workspace_dir: created_dir, port: 0, auto_port_fallback: true, lang_override: None, demo: false,
    }).expect("start srv2");
    let (st2, st_after) = get_json(srv2.port(), "/api/state");
    assert_eq!(st2, 200);
    assert_eq!(st_after["source_plan_path"], verbatim_str);
    assert_eq!(st_after["prefs"]["last_plan_path"], verbatim_str);
    assert_eq!(st_after["prefs"]["last_plan_dir"], verbatim_dir);
    let (st_fs, fs_res) = get_json(srv2.port(), "/api/fs/list?kind=plan");
    assert_eq!(st_fs, 200);
    assert_eq!(fs_res["current_dir"], verbatim_dir);
    srv2.shutdown();
}

#[test]
fn web_api_blocking_sets_animatic_and_blender_e2e() {
    let _g = serial_guard();
    let ws = scratch_dir("blk_ws");
    let cfg_dir = scratch_dir("blk_cfg");
    std::env::set_var(CONFIG_DIR_ENV, &cfg_dir);

    let mut srv = start_web_server(WebServerConfig {
        workspace_dir: ws, port: 0, auto_port_fallback: true,
        lang_override: Some("en".to_string()), demo: false,
    }).expect("start web server");
    let port = srv.port();

    // 1. /api/state exposes blender discovery, pose_presets, blocking_evals, prefs.blender_bin
    let (st, state0) = get_json(port, "/api/state");
    assert_eq!(st, 200);
    assert!(state0["blender"]["found"].is_boolean());
    assert!(state0["pose_presets"].as_array().unwrap().len() >= 8);
    assert!(state0["blocking_evals"].is_array() && state0["prefs"]["blender_bin"].is_null());

    // 2. Import Genesis 9 plan -> auto-populates sets + blocking_evals aligned 1-to-1 with shots
    let plan_path = scratch_dir("blk_plan").join("gen09_sets.md");
    fs::write(&plan_path, GEN09_V31_PLAN).unwrap();
    let (st, imp) = post_json(port, "/api/project/import-plan", &json!({ "plan_path": plan_path.to_string_lossy() }));
    assert_eq!(st, 200, "import-plan failed: {imp}");
    assert_eq!(imp["state"]["project"]["sets"].as_array().unwrap().len(), 2);
    assert_eq!(imp["state"]["blocking_evals"].as_array().unwrap().len(), 5);
    assert_eq!(imp["state"]["blocking_evals"][1]["all_passed"], true);
    assert_eq!(imp["state"]["blocking_evals"][3]["all_passed"], true);

    let (st, _) = post_json(port, "/api/shot/update", &json!({ "shot_idx": 0, "duration_frames": 24 }));
    assert_eq!(st, 200);

    // 3. Configure & clear blender_bin in UserPrefs
    let (st, r_cfg) = post_json(port, "/api/blocking/set-blender-bin", &json!({ "path": "/nonexistent/custom/blender" }));
    assert_eq!(st, 200);
    assert_eq!(r_cfg["state"]["prefs"]["blender_bin"], "/nonexistent/custom/blender");
    assert_eq!(r_cfg["state"]["blender"]["configured"], "/nonexistent/custom/blender");
    let (st, r_clr) = post_json(port, "/api/blocking/set-blender-bin", &json!({ "path": null }));
    assert_eq!(st, 200);
    assert!(r_clr["state"]["prefs"]["blender_bin"].is_null());

    // 4. Set upsert, mode escalation, shot blocking update, set delete + Undo
    let (st, r_set) = post_json(port, "/api/blocking/set/upsert", &json!({
        "set": {
            "id": "set_custom_stage", "name": "Custom Courtyard", "description": "Test", "ground_y": 0.0,
            "elements": [{
                "id": "wall_1", "name": "Wall", "kind": "architecture",
                "position": [0.0, 0.0, -4.0], "size": [4.0, 2.5, 0.5],
                "yaw_deg": 0.0, "is_hidden_volume": false, "notes": ""
            }]
        }
    }));
    assert_eq!(st, 200, "set/upsert failed: {r_set}");
    assert_eq!(r_set["state"]["project"]["sets"].as_array().unwrap().len(), 3);

    let (st, r_mode) = post_json(port, "/api/blocking/mode", &json!({ "shot_idx": 0, "mode": "stage_3d" }));
    assert_eq!(st, 200, "blocking/mode failed: {r_mode}");
    assert_eq!(r_mode["state"]["project"]["shots"][0]["blocking"]["mode"], "stage_3d");

    let mut blk = r_mode["state"]["project"]["shots"][0]["blocking"].clone();
    blk["set_id"] = json!("set_custom_stage");
    blk["characters"] = json!([{
        "character_id": "sheet_noah", "label": "Noah",
        "start_pos": [0.0, 0.5, 0.0], "start_yaw_deg": 0.0, "start_pose": "standing",
        "end_pos": [0.0, 0.5, 0.0], "end_yaw_deg": 0.0, "end_pose": "standing",
        "custom_pose_note": "", "height_m": 1.72, "body_width_m": 0.48, "is_speaking": false
    }]);
    let (st, r_upd) = post_json(port, "/api/blocking/shot/update", &json!({ "shot_idx": 0, "blocking": blk }));
    assert_eq!(st, 200, "shot/update failed: {r_upd}");
    assert_eq!(r_upd["state"]["blocking_evals"][0]["all_passed"], false);

    let (st, r_del) = post_json(port, "/api/blocking/set/delete", &json!({ "set_id": "set_custom_stage" }));
    assert_eq!(st, 200);
    assert_eq!(r_del["state"]["project"]["sets"].as_array().unwrap().len(), 2);
    assert!(r_del["state"]["project"]["shots"][0]["blocking"]["set_id"].is_null());

    let (st, r_undo) = post_json(port, "/api/undo", &json!({}));
    assert_eq!(st, 200);
    assert_eq!(r_undo["state"]["project"]["sets"].as_array().unwrap().len(), 3);
    assert_eq!(r_undo["state"]["project"]["shots"][0]["blocking"]["set_id"], "set_custom_stage");

    // 5. 2D Animatic endpoints: add-keyframe (non-clobber), render, import-clip, remove-keyframe
    let ext_dir = scratch_dir("blk_2d");
    let kf1 = ext_dir.join("kf.png");
    let kf2 = scratch_dir("blk_2d_b").join("kf.png");
    synthesize_keyframe_png(&kf1, 320, 180, 11, SynthTierStyle::Draft).unwrap();
    synthesize_keyframe_png(&kf2, 320, 180, 22, SynthTierStyle::Standard).unwrap();

    let (st, r_kf1) = post_json(port, "/api/blocking/2d/add-keyframe", &json!({ "shot_idx": 0, "src_path": kf1.to_string_lossy() }));
    assert_eq!(st, 200, "add-keyframe 1 failed: {r_kf1}");
    let (st, r_kf2) = post_json(port, "/api/blocking/2d/add-keyframe", &json!({ "shot_idx": 0, "src_path": kf2.to_string_lossy() }));
    assert_eq!(st, 200, "add-keyframe 2 failed: {r_kf2}");
    let kfs = r_kf2["state"]["project"]["shots"][0]["blocking"]["animatic_2d"]["keyframes"].as_array().unwrap();
    assert_eq!(kfs.len(), 2);
    assert_ne!(kfs[0]["path"], kfs[1]["path"]);

    let (st, r_anim) = post_json(port, "/api/blocking/2d/render", &json!({ "shot_idx": 0, "motion_pan_zoom": false }));
    assert_eq!(st, 200, "2d/render failed: {r_anim}");
    let anim_rel = r_anim["state"]["project"]["shots"][0]["blocking"]["animatic_2d"]["rendered_animatic"]["path"].as_str().unwrap();
    let anim_http = send_http(port, "HEAD", &format!("/api/media/{anim_rel}"), &[], &[]);
    assert_eq!(anim_http.status, 200);
    assert_eq!(anim_http.header("content-type"), Some("video/mp4"));

    let src_clip = ext_dir.join("anime_ref.mp4");
    synthesize_shot_mp4(
        &src_clip,
        &SynthVisualSpec::new(320, 180, 24, 12, 99, SynthTierStyle::Draft, "anime_ref"),
    )
    .unwrap();
    let (st, r_clip) = post_json(port, "/api/blocking/2d/import-clip", &json!({ "shot_idx": 0, "src_path": src_clip.to_string_lossy() }));
    assert_eq!(st, 200, "2d/import-clip failed: {r_clip}");
    assert!(r_clip["state"]["project"]["shots"][0]["blocking"]["animatic_2d"]["external_clip"].is_object());

    let (st, r_rm) = post_json(port, "/api/blocking/2d/remove-keyframe", &json!({ "shot_idx": 0, "index": 0 }));
    assert_eq!(st, 200);
    assert_eq!(r_rm["state"]["project"]["shots"][0]["blocking"]["animatic_2d"]["keyframes"].as_array().unwrap().len(), 1);

    // 6. Blender headless render & reimport (when local Blender is discovered)
    if state0["blender"]["found"] == true {
        let (st, r_br) = post_json(port, "/api/blocking/blender/render", &json!({ "shot_idx": 0 }));
        assert_eq!(st, 200, "blender/render failed: {r_br}");
        let vp_rel = r_br["state"]["project"]["shots"][0]["blocking"]["passes"]["viewport_png"]["path"].as_str().unwrap();
        let vp_get = send_http(port, "GET", &format!("/api/media/{vp_rel}"), &[], &[]);
        assert_eq!(vp_get.status, 200);
        assert_eq!(vp_get.header("content-type"), Some("image/png"));

        let (st, r_reimp) = post_json(port, "/api/blocking/blender/reimport", &json!({ "shot_idx": 0 }));
        assert_eq!(st, 200, "blender/reimport failed: {r_reimp}");
        let vp_rel2 = r_reimp["state"]["project"]["shots"][0]["blocking"]["passes"]["viewport_png"]["path"].as_str().unwrap();
        assert_ne!(vp_rel, vp_rel2);
    }

    srv.shutdown();
}
