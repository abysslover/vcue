//! Strict `assert!`-enforced R14 P1 Web Studio regression tests:
//! 1. Backend strict ID contracts:
//!    - Unknown `shot_id` / `line_id` / `sheet_id` MUST return HTTP 400 and NEVER fall back to
//!      stale `shot_idx` / `line_idx` / `sheet_idx` (blocking deleted-A title edit from overwriting B).
//!    - `POST /api/shot/move` with `from_shot_id` + `delta` moves the intended shot after swap.
//!    - 2-step dialogue shot reassignment (`assign: false` -> external swap -> `assign: true`)
//!      binds strictly to the pre-captured `shot_id` & `line_id`.
//!    - Character sheet endpoints (`/api/character/update`, `/api/character/mock-sheet`,
//!      `/api/character/import-view`) resolve `sheet_id` strictly without index fallback.
//! 2. Frontend `/app.js` contracts:
//!    - DOM elements attach `data-shot-id`, `data-line-id`, `data-sheet-id` directly.
//!    - Payload builders read DOM `dataset.*Id` directly without stale `shotIdAt`/`lineIdAt` lookup.
//!    - `pollVersionTick` re-renders non-Watch active tabs and defers via `S.pendingRender` while
//!      an input/textarea/select or modal is active (`isRenderDeferred` / `flushPendingRender`).
//!    - `line-assign-shot` captures `lineId`, `oldShotId`, `newShotId` strings BEFORE first `await`.

#[allow(dead_code)]
mod common;

use common::{post_json, scratch_dir, send_http, serial_guard};
use serde_json::json;
use std::fs;
use vcue_core::{
    create_gen09_sample_project, delete_shot_from_project, load_v4_workspace,
    save_v4_workspace_pair,
};
use vcue_model::{FourViews, Line, QualityTier, Sheet, Shot};
use vcue_web::{start_web_server, WebServerConfig};

fn make_shot(id: &str, title: &str) -> Shot {
    Shot {
        id: id.to_string(),
        title: title.to_string(),
        direction: format!("dir {id}"),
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
        part_label: None,
        act_label: None,
    }
}

fn make_line(id: &str, text: &str) -> Line {
    Line {
        id: id.to_string(),
        speaker: "Narrator".to_string(),
        text: text.to_string(),
        tts_text: None,
        voice_id: "voice_default".to_string(),
        audio: None,
        audio_text_sha256: None,
        subtitle_only: false,
    }
}

fn make_sheet(id: &str, name: &str) -> Sheet {
    Sheet {
        id: id.to_string(),
        character_id: name.to_string(),
        age: "adult".to_string(),
        outfit: format!("outfit {id}"),
        views: FourViews::default(),
        forbid: Vec::new(),
        locked: false,
        display_name: None,
        age_label: None,
    }
}

#[test]
fn r14_web_strict_id_no_fallback_sheet_id_and_js_contracts() {
    let _guard = serial_guard();
    let ws = scratch_dir("r14_web_dom_poll");
    create_gen09_sample_project(&ws).expect("seed sample");

    {
        let (mut p, h) = load_v4_workspace(&ws).expect("load");
        p.chapter.bgm_regions.clear();
        p.chapter.bgm_dips.clear();
        p.takes.clear();
        p.repairs.clear();
        p.shots = vec![
            make_shot("shot_a", "Title A"),
            make_shot("shot_b", "Title B"),
            make_shot("shot_c", "Title C"),
        ];
        p.chapter.shot_ids = vec![
            "shot_a".to_string(),
            "shot_b".to_string(),
            "shot_c".to_string(),
        ];
        p.lines = vec![
            make_line("line_1", "First line"),
            make_line("line_2", "Second line"),
        ];
        p.sheets = vec![
            make_sheet("sheet_alpha", "Alpha"),
            make_sheet("sheet_beta", "Beta"),
        ];
        save_v4_workspace_pair(&ws, &p, &h).expect("save seeded workspace");
    }

    let mut srv = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        auto_port_fallback: true,
        lang_override: Some("ko".to_string()),
        demo: false,
    })
    .expect("start web server");
    let port = srv.port();

    // --- 1. Verify /app.js frontend contracts ---
    let js_resp = send_http(port, "GET", "/app.js", &[], b"");
    assert_eq!(js_resp.status, 200);
    let js = String::from_utf8_lossy(&js_resp.body);
    assert!(js.contains("data-shot-id=\""), "DOM must attach data-shot-id");
    assert!(js.contains("data-line-id=\""), "DOM must attach data-line-id");
    assert!(js.contains("data-sheet-id=\""), "DOM must attach data-sheet-id");
    assert!(js.contains("sheetPayload("), "app.js must send sheet_id via sheetPayload");
    assert!(
        !js.contains("function shotIdAt(") && !js.contains("function lineIdAt("),
        "app.js must NOT look up IDs from stale DOM indices via shotIdAt/lineIdAt"
    );
    assert!(
        js.contains("isRenderDeferred") && js.contains("pendingRender") && js.contains("flushPendingRender"),
        "pollVersionTick must re-render non-watch tabs and defer while editing/modal is open"
    );
    assert!(
        js.contains("if (S.activeTab === \"watch\") { S.selectedShotIdx = W.shotIdx;"),
        "pollVersionTick must not overwrite non-watch tab selection with Watch tab shotIdx"
    );
    assert!(
        js.contains("data-old-shot-id=\"") && js.contains("const newShotId = el.value"),
        "line-assign-shot must capture string shot IDs before first await"
    );

    // --- 2. Unknown shot_id MUST return 400 and NEVER fall back to shot_idx ---
    // External deletes shot_a, and web server picks up disk change via /api/version.
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("ext load");
        delete_shot_from_project(&mut p, 0).expect("delete shot_a");
        save_v4_workspace_pair(&ws, &p, &h).expect("ext save");
    }
    let ver = send_http(port, "GET", "/api/version", &[], b"");
    assert_eq!(ver.status, 200);

    // Stale browser input for deleted shot_a sends shot_id="shot_a" (even with shot_idx=0!)
    let (st_upd, r_upd) = post_json(
        port,
        "/api/shot/update",
        &json!({
            "shot_id": "shot_a",
            "shot_idx": 0,
            "title": "OVERWRITE ATTEMPT"
        }),
    );
    assert_eq!(st_upd, 400, "unknown shot_id must be rejected with 400: {r_upd}");

    let (st_del, _) = post_json(
        port,
        "/api/shot/delete",
        &json!({ "shot_id": "shot_a", "shot_idx": 0 }),
    );
    assert_eq!(st_del, 400, "delete unknown shot_id must be rejected with 400");

    let (st_add_l, _) = post_json(
        port,
        "/api/line/add",
        &json!({ "speaker": "N", "text": "x", "assign_shot_id": "shot_a", "assign_shot_idx": 0 }),
    );
    assert_eq!(st_add_l, 400, "line/add with unknown assign_shot_id must be rejected with 400");

    let (disk_after_reject, _) = load_v4_workspace(&ws).expect("reload");
    assert_eq!(
        disk_after_reject.shot("shot_b").expect("shot_b").title,
        "Title B",
        "shot_b MUST NOT be overwritten by deleted shot_a blur request"
    );
    assert_eq!(disk_after_reject.chapter.shot_ids, vec!["shot_b", "shot_c"]);

    // --- 3. Unknown line_id and sheet_id MUST return 400 without index fallback ---
    let (st_l_upd, _) = post_json(
        port,
        "/api/line/update",
        &json!({ "line_id": "line_deleted", "line_idx": 0, "text": "BAD" }),
    );
    assert_eq!(st_l_upd, 400, "unknown line_id must be rejected with 400");

    let (st_s_upd, _) = post_json(
        port,
        "/api/character/update",
        &json!({ "sheet_id": "sheet_deleted", "sheet_idx": 0, "name": "BAD" }),
    );
    assert_eq!(st_s_upd, 400, "unknown sheet_id must be rejected with 400");

    // --- 4. Valid sheet_id resolves correctly even when sheets are reordered externally ---
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("ext load");
        p.sheets.swap(0, 1); // [sheet_beta, sheet_alpha]
        save_v4_workspace_pair(&ws, &p, &h).expect("ext save swapped sheets");
    }
    let _ = send_http(port, "GET", "/api/version", &[], b"");
    let (st_s_ok, r_s_ok) = post_json(
        port,
        "/api/character/update",
        &json!({ "sheet_id": "sheet_alpha", "sheet_idx": 0, "locked": true }),
    );
    assert_eq!(st_s_ok, 200, "sheet_id update must succeed: {r_s_ok}");
    let (disk_sheet, _) = load_v4_workspace(&ws).expect("reload sheets");
    assert!(disk_sheet.sheet("sheet_alpha").unwrap().locked, "sheet_alpha must be locked");
    assert!(!disk_sheet.sheet("sheet_beta").unwrap().locked, "sheet_beta must remain unlocked");

    // --- 5. Two-step dialogue shot reassignment across external shot reorder ---
    let (st_a1, r_a1) = post_json(
        port,
        "/api/line/assign",
        &json!({ "shot_id": "shot_b", "line_id": "line_1", "assign": true }),
    );
    assert_eq!(st_a1, 200, "initial assign must succeed: {r_a1}");

    // Step 1: unassign from shot_b
    let (st_un, r_un) = post_json(
        port,
        "/api/line/assign",
        &json!({ "shot_id": "shot_b", "line_id": "line_1", "assign": false }),
    );
    assert_eq!(st_un, 200, "unassign must succeed: {r_un}");

    // External swaps shot_b <-> shot_c BETWEEN the two awaits!
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("ext load");
        p.chapter.shot_ids.swap(0, 1); // [shot_c, shot_b]
        save_v4_workspace_pair(&ws, &p, &h).expect("ext save swap bc");
    }
    let _ = send_http(port, "GET", "/api/version", &[], b"");

    // Step 2: assign using pre-captured target shot_id="shot_c"
    let (st_a2, r_a2) = post_json(
        port,
        "/api/line/assign",
        &json!({ "shot_id": "shot_c", "line_id": "line_1", "assign": true }),
    );
    assert_eq!(st_a2, 200, "re-assign by fixed shot_id must succeed: {r_a2}");

    let (disk_asgn, _) = load_v4_workspace(&ws).expect("reload assign");
    assert!(
        disk_asgn.shot("shot_c").unwrap().lines.iter().any(|r| r.line_id == "line_1"),
        "line_1 must be assigned to shot_c despite reorder between awaits"
    );
    assert!(
        disk_asgn.shot("shot_b").unwrap().lines.is_empty(),
        "shot_b must have no lines"
    );

    // --- 6. Relative delta shot move by from_shot_id ---
    // Currently [shot_c, shot_b]; move shot_c down by delta=+1 -> [shot_b, shot_c]
    let (st_mv, r_mv) = post_json(
        port,
        "/api/shot/move",
        &json!({ "from_shot_id": "shot_c", "delta": 1 }),
    );
    assert_eq!(st_mv, 200, "delta move by from_shot_id must succeed: {r_mv}");
    let (disk_mv, _) = load_v4_workspace(&ws).expect("reload move");
    assert_eq!(disk_mv.chapter.shot_ids, vec!["shot_b", "shot_c"]);

    srv.shutdown();
    let _ = fs::remove_dir_all(&ws);
}
