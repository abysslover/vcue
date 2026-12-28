//! Strict `assert!`-enforced R13 P1 Web Studio regression tests:
//! Verifies that Web Studio tracks `selectedShotId` / `selectedLineId` in the browser store,
//! sends explicit `shot_id` / `line_id` alongside indices, re-synchronizes `S.selectedShotIdx`
//! by ID inside `hydrateState`, and that server endpoints prioritize `shot_id` / `line_id` so
//! concurrent external shot reordering, front-insertion, or deletion never misdirects edits.

#[allow(dead_code)]
mod common;

use common::{post_json, scratch_dir, send_http, serial_guard};
use serde_json::json;
use std::fs;
use vcue_core::v4_sample::{SAMPLE_SHOT1_ID, SAMPLE_SHOT2_ID};
use vcue_core::{
    create_gen09_sample_project, delete_line_from_project, delete_shot_from_project,
    load_v4_workspace, save_v4_workspace_pair,
};
use vcue_model::{Line, QualityTier, Shot};
use vcue_web::{start_web_server, WebServerConfig};

#[test]
fn r13_web_shot_and_line_edits_stay_bound_to_id_across_reorder_insert_delete() {
    let _guard = serial_guard();
    let ws = scratch_dir("r13_web_sel");
    create_gen09_sample_project(&ws).expect("seed sample project");

    // Start both shots unapproved and ensure >= 2 lines exist so we can test approval + line shift.
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("load");
        p.shot_mut(SAMPLE_SHOT1_ID).unwrap().approved_take_id = None;
        p.shot_mut(SAMPLE_SHOT2_ID).unwrap().approved_take_id = None;
        p.lines.push(Line {
            id: "line_r13_web_second".to_string(),
            speaker: "SpeakerB".to_string(),
            text: "Web second line".to_string(),
            tts_text: None,
            voice_id: "voice_b".to_string(),
            audio: None,
            audio_text_sha256: None,
            subtitle_only: false,
        });
        save_v4_workspace_pair(&ws, &p, &h).expect("save unapproved + 2 lines");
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

    // 0. Verify /app.js embeds ID-based selection tracking + hydrateState re-sync + shot_id payloads.
    let js_resp = send_http(port, "GET", "/app.js", &[], b"");
    assert_eq!(js_resp.status, 200);
    let js_body = String::from_utf8_lossy(&js_resp.body);
    assert!(js_body.contains("selectedShotId"), "app.js must track selectedShotId");
    assert!(js_body.contains("shotPayload("), "app.js must send shot_id via shotPayload");
    assert!(js_body.contains("linePayload("), "app.js must send line_id via linePayload");
    assert!(
        js_body.contains("shots.findIndex((s) => s.id === prevShotId)"),
        "hydrateState must re-sync selectedShotIdx by prevShotId"
    );

    let (p0, _) = load_v4_workspace(&ws).expect("load initial");
    let s1_dur0 = p0.shot(SAMPLE_SHOT1_ID).unwrap().duration_frames;
    let s2_dur0 = p0.shot(SAMPLE_SHOT2_ID).unwrap().duration_frames;

    // 1. External writer swaps Shot 1 and Shot 2 on disk BEFORE web server polls.
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("ext load");
        p.chapter.shot_ids.swap(0, 1);
        save_v4_workspace_pair(&ws, &p, &h).expect("ext save swap");
    }

    // Browser (still holding stale shot_idx=1 for Shot 2) sends explicit shot_id + duration update.
    let (st1, r1) = post_json(
        port,
        "/api/shot/update",
        &json!({
            "shot_id": SAMPLE_SHOT2_ID,
            "shot_idx": 1,
            "duration_frames": s2_dur0 + 24,
        }),
    );
    assert_eq!(st1, 200, "shot update must succeed: {r1}");
    let merged_order: Vec<&str> = r1["state"]["project"]["chapter"]["shot_ids"]
        .as_array()
        .expect("shot_ids")
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(merged_order, vec![SAMPLE_SHOT2_ID, SAMPLE_SHOT1_ID]);

    // Simulate browser hydrateState re-syncing selectedShotIdx by ID -> index 0, then approving + title edit!
    let new_idx = merged_order
        .iter()
        .position(|&id| id == SAMPLE_SHOT2_ID)
        .expect("Shot 2 index");
    assert_eq!(new_idx, 0);

    let (st2, r2) = post_json(
        port,
        "/api/shot/update",
        &json!({
            "shot_id": SAMPLE_SHOT2_ID,
            "shot_idx": new_idx,
            "title": "R13 Web Edited Shot 2",
        }),
    );
    assert_eq!(st2, 200, "2nd shot update must succeed: {r2}");

    let (st3, r3) = post_json(
        port,
        "/api/video/approve",
        &json!({
            "shot_id": SAMPLE_SHOT2_ID,
            "shot_idx": new_idx,
        }),
    );
    assert_eq!(st3, 200, "approve must succeed: {r3}");

    let (disk1, _) = load_v4_workspace(&ws).expect("reload after swap edits");
    assert_eq!(disk1.shot(SAMPLE_SHOT2_ID).unwrap().duration_frames, s2_dur0 + 24);
    assert_eq!(disk1.shot(SAMPLE_SHOT2_ID).unwrap().title, "R13 Web Edited Shot 2");
    assert_eq!(
        disk1.shot(SAMPLE_SHOT2_ID).unwrap().approved_take_id.as_deref(),
        Some("take_shot2_base")
    );
    assert_eq!(disk1.shot(SAMPLE_SHOT1_ID).unwrap().duration_frames, s1_dur0);
    assert!(
        disk1.shot(SAMPLE_SHOT1_ID).unwrap().approved_take_id.is_none(),
        "Shot 1 must NOT be erroneously approved"
    );

    // 2. External writer inserts a new shot at index 0 (shifting Shot 2 from 0 -> 1).
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("ext load insert");
        p.shots.push(Shot {
            id: "shot_web_front".to_string(),
            title: "Front Inserted".to_string(),
            direction: "open".to_string(),
            duration_frames: 48,
            lines: Vec::new(),
            sheet_ids: Vec::new(),
            selected_take_id: None,
            approved_take_id: None,
            quality_tier: QualityTier::Draft,
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: true,
            part_label: None,
            act_label: None,
        });
        p.chapter.shot_ids.insert(0, "shot_web_front".to_string());
        save_v4_workspace_pair(&ws, &p, &h).expect("ext save insert");
    }

    let (st4, r4) = post_json(
        port,
        "/api/shot/update",
        &json!({
            "shot_id": SAMPLE_SHOT2_ID,
            "shot_idx": 0, // stale index before poll!
            "duration_frames": s2_dur0 + 48,
        }),
    );
    assert_eq!(st4, 200, "update after front insert must succeed: {r4}");
    let (disk2, _) = load_v4_workspace(&ws).expect("reload after insert");
    assert_eq!(
        disk2.chapter.shot_ids,
        vec!["shot_web_front", SAMPLE_SHOT2_ID, SAMPLE_SHOT1_ID]
    );
    assert_eq!(disk2.shot(SAMPLE_SHOT2_ID).unwrap().duration_frames, s2_dur0 + 48);
    assert_eq!(disk2.shot("shot_web_front").unwrap().duration_frames, 48);

    // 3. External writer deletes shot_web_front (index 0) and line 0 before web polls.
    let target_line_id = disk2.lines[1].id.clone();
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("ext load delete");
        delete_shot_from_project(&mut p, 0).expect("delete front shot");
        delete_line_from_project(&mut p, 0).expect("delete line 0");
        save_v4_workspace_pair(&ws, &p, &h).expect("ext save delete");
    }

    // Even with stale shot_idx=1 / line_idx=1, explicit shot_id / line_id hits exact targets!
    let (st5, r5) = post_json(
        port,
        "/api/shot/update",
        &json!({
            "shot_id": SAMPLE_SHOT2_ID,
            "shot_idx": 1,
            "duration_frames": s2_dur0 + 72,
        }),
    );
    assert_eq!(st5, 200, "update after front delete must succeed: {r5}");

    let (st6, r6) = post_json(
        port,
        "/api/line/update",
        &json!({
            "line_id": target_line_id,
            "line_idx": 1,
            "text": "R13 Web Edited Line 1",
        }),
    );
    assert_eq!(st6, 200, "line update after preceding line delete must succeed: {r6}");

    let (disk3, _) = load_v4_workspace(&ws).expect("reload final");
    assert_eq!(disk3.chapter.shot_ids, vec![SAMPLE_SHOT2_ID, SAMPLE_SHOT1_ID]);
    assert!(disk3.shot("shot_web_front").is_none());
    assert_eq!(disk3.shot(SAMPLE_SHOT2_ID).unwrap().duration_frames, s2_dur0 + 72);
    assert_eq!(
        disk3.line(&target_line_id).expect("target line kept").text,
        "R13 Web Edited Line 1"
    );

    srv.shutdown();
    let _ = fs::remove_dir_all(&ws);
}
