//! Strict `assert!`-enforced R16 P1/P2 Web Studio regression tests:
//! 1. Never-saved shot (`shot.blocking == None`):
//!    - Patching the first default character's X=9 initializes default blocking and saves 9.0.
//!    - Removing the first default character initializes default blocking and removes it cleanly.
//! 2. Duplicate `character_id` disambiguation (`char_occ`, `char_occ_count`):
//!    - Removing P2 (`char_occ=1, char_occ_count=2`) removes ONLY P2 and preserves P1.
//!    - Patching P2's X=9 (`char_occ=1, char_occ_count=2`) mutates ONLY P2 and leaves P1 intact.
//!    - Ambiguous request without `char_occ`/`char_occ_count` when duplicates exist returns 400.
//!    - Stale `char_occ_count` after an external duplicate deletion returns 400 without mutating.
//! 3. Frontend `/app.js` contracts for `data-char-occ`, `data-char-occ-count`, and phase-scoped
//!    camera draft clearing (`clearCamDraftPhase`).

#[allow(dead_code)]
mod common;

use common::{post_json, scratch_dir, send_http, serial_guard};
use serde_json::json;
use std::fs;
use vcue_core::{create_gen09_sample_project, load_v4_workspace, save_v4_workspace_pair};
use vcue_model::{CharacterPlacement, GuidanceMode, PosePreset, ShotBlocking};
use vcue_web::{start_web_server, WebServerConfig};

fn make_char(id: &str, label: &str, x: f32) -> CharacterPlacement {
    CharacterPlacement {
        character_id: id.to_string(),
        label: label.to_string(),
        start_pos: [x, 0.0, 0.0],
        end_pos: [x, 0.0, 0.0],
        start_pose: PosePreset::Standing,
        end_pose: PosePreset::Standing,
        ..CharacterPlacement::default()
    }
}

#[test]
fn r16_web_unsaved_blocking_char_op_and_duplicate_char_id_disambiguation() {
    let _guard = serial_guard();
    let ws = scratch_dir("r16_web_blocking_char_edge");
    create_gen09_sample_project(&ws).expect("seed sample");

    let (shot0_id, shot1_id, first_sheet_id) = {
        let (mut p, h) = load_v4_workspace(&ws).expect("load");
        let s0 = p.chapter.shot_ids[0].clone();
        let s1 = p.chapter.shot_ids[1].clone();
        let sh_id = p.sheets[0].id.clone();
        let sh2_id = p.sheets[1 % p.sheets.len()].id.clone();
        // Ensure both shot 0 and shot 1 have blocking == None and populated sheet_ids.
        p.shot_mut(&s0).unwrap().blocking = None;
        p.shot_mut(&s0).unwrap().sheet_ids = vec![sh_id.clone(), sh2_id.clone()];
        p.shot_mut(&s1).unwrap().blocking = None;
        p.shot_mut(&s1).unwrap().sheet_ids = vec![sh_id.clone(), sh2_id];
        save_v4_workspace_pair(&ws, &p, &h).expect("save unsaved blocking shots");
        (s0, s1, sh_id)
    };

    let mut srv = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        auto_port_fallback: true,
        lang_override: Some("ko".to_string()),
        demo: false,
    })
    .expect("start web server");
    let port = srv.port();

    // --- 0. Verify /app.js contracts ---
    let js_resp = send_http(port, "GET", "/app.js", &[], b"");
    assert_eq!(js_resp.status, 200);
    let js = String::from_utf8_lossy(&js_resp.body);
    assert!(
        js.contains("data-char-occ=\"")
            && js.contains("data-char-occ-count=\"")
            && js.contains("char_occ:")
            && js.contains("char_occ_count:"),
        "app.js must emit and send char_occ and char_occ_count for duplicate ID disambiguation"
    );
    assert!(
        js.contains("function clearCamDraftPhase(") && js.contains("clearCamDraftPhase(shotId, ph"),
        "app.js must clear camera drafts strictly per saved phase (start/end)"
    );

    // --- 1. Never-saved shot (blocking == None): patch first character X=9 ---
    let (st_z1, r_z1) = post_json(
        port,
        "/api/blocking/shot/update",
        &json!({
            "shot_id": shot0_id,
            "char_id": first_sheet_id,
            "char_occ": 0,
            "char_occ_count": 1,
            "char_op": "patch",
            "phase": "start",
            "axis": 0,
            "value": 9.0
        }),
    );
    assert_eq!(st_z1, 200, "Z1 unsaved shot char X=9 must succeed: {r_z1}");
    let (d1, _) = load_v4_workspace(&ws).expect("reload Z1");
    let blk1 = d1.shot(&shot0_id).unwrap().blocking.as_ref().expect("blocking created");
    assert!((blk1.characters[0].start_pos[0] - 9.0).abs() < 1e-4, "first char X must be 9.0");

    // --- 2. Never-saved shot (blocking == None): remove first character ---
    let (st_z2, r_z2) = post_json(
        port,
        "/api/blocking/shot/update",
        &json!({
            "shot_id": shot1_id,
            "char_id": first_sheet_id,
            "char_occ": 0,
            "char_occ_count": 1,
            "char_op": "remove"
        }),
    );
    assert_eq!(st_z2, 200, "Z2 unsaved shot remove first char must succeed: {r_z2}");
    let (d2, _) = load_v4_workspace(&ws).expect("reload Z2");
    let blk2 = d2.shot(&shot1_id).unwrap().blocking.as_ref().expect("blocking created");
    assert_eq!(blk2.characters.len(), 1, "first character must be removed, leaving 1");

    // --- 3 & 4. Duplicate character_id (P1 + P2): patch P2 X=9, then remove P2 ---
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("load for dup");
        let blk = p
            .shot_mut(&shot0_id)
            .unwrap()
            .blocking
            .get_or_insert_with(ShotBlocking::default);
        blk.mode = GuidanceMode::Stage3D;
        blk.characters = vec![
            make_char("dup_hero", "P1", -1.0),
            make_char("dup_hero", "P2", 1.0),
        ];
        save_v4_workspace_pair(&ws, &p, &h).expect("save dup chars");
    }

    // Ambiguous request (missing char_occ/char_occ_count while count=2) MUST return 400!
    let (st_ambig, _) = post_json(
        port,
        "/api/blocking/shot/update",
        &json!({
            "shot_id": shot0_id,
            "char_id": "dup_hero",
            "char_op": "remove"
        }),
    );
    assert_eq!(st_ambig, 400, "ambiguous duplicate char_id without occ/count must be 400");

    // Z4: Patch P2 (char_occ=1, char_occ_count=2) X=9 -> P1 stays -1.0, P2 becomes 9.0!
    let (st_z4, r_z4) = post_json(
        port,
        "/api/blocking/shot/update",
        &json!({
            "shot_id": shot0_id,
            "char_id": "dup_hero",
            "char_occ": 1,
            "char_occ_count": 2,
            "char_op": "patch",
            "phase": "start",
            "axis": 0,
            "value": 9.0
        }),
    );
    assert_eq!(st_z4, 200, "Z4 patch P2 must succeed: {r_z4}");
    let (d4, _) = load_v4_workspace(&ws).expect("reload Z4");
    let chars4 = &d4.shot(&shot0_id).unwrap().blocking.as_ref().unwrap().characters;
    assert_eq!(chars4.len(), 2);
    assert!((chars4[0].start_pos[0] - (-1.0)).abs() < 1e-4, "P1 X must remain -1.0");
    assert!((chars4[1].start_pos[0] - 9.0).abs() < 1e-4, "P2 X must become 9.0");

    // Z3: Remove P2 (char_occ=1, char_occ_count=2) -> ONLY P2 removed, P1 preserved!
    let (st_z3, r_z3) = post_json(
        port,
        "/api/blocking/shot/update",
        &json!({
            "shot_id": shot0_id,
            "char_id": "dup_hero",
            "char_occ": 1,
            "char_occ_count": 2,
            "char_op": "remove"
        }),
    );
    assert_eq!(st_z3, 200, "Z3 remove P2 must succeed: {r_z3}");
    let (d3, _) = load_v4_workspace(&ws).expect("reload Z3");
    let chars3 = &d3.shot(&shot0_id).unwrap().blocking.as_ref().unwrap().characters;
    assert_eq!(chars3.len(), 1);
    assert_eq!(chars3[0].label, "P1", "P1 must survive and P2 must be removed");

    // --- 5. Stale char_occ_count after external deletion MUST return 400 ---
    // Currently only 1 "dup_hero" remains; stale client still sends char_occ=0, char_occ_count=2!
    let (st_stale, r_stale) = post_json(
        port,
        "/api/blocking/shot/update",
        &json!({
            "shot_id": shot0_id,
            "char_id": "dup_hero",
            "char_occ": 0,
            "char_occ_count": 2,
            "char_op": "remove"
        }),
    );
    assert_eq!(
        st_stale, 400,
        "stale char_occ_count mismatch MUST return 400 without removing survivor: {r_stale}"
    );
    let (d5, _) = load_v4_workspace(&ws).expect("reload after stale reject");
    assert_eq!(
        d5.shot(&shot0_id).unwrap().blocking.as_ref().unwrap().characters.len(),
        1,
        "surviving P1 must remain untouched"
    );

    srv.shutdown();
    let _ = fs::remove_dir_all(&ws);
}
