//! V13, V14, and V15-1/V15-2 Web Studio API & UI asset contract tests (synthetic fixtures only).

#[allow(dead_code)]
use crate::common::{get_json, scratch_dir, send_http, serial_guard};
use std::fs;
use std::path::Path;
use vcue_core::{add_remark, reply_remark, save_v4_workspace_pair};
use vcue_gui_primitives::prefs::{is_test_harness_process, should_use_user_prefs};
use vcue_model::{
    sha256_file, Chapter, FileRef, FourViews, ProjectHistoryV4, ProjectV4, QualityTier,
    RemarkContext, RemarkStatus, Sheet, Shot, SCHEMA_PROJECT_V4,
};
use vcue_web::{start_web_server, WebServerConfig};

/// Minimal valid 1x1 RGB PNG bytes (no external encoder crate required).
const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00,
    0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E,
    0x44, 0xAE, 0x42, 0x60, 0x82,
];

fn write_tiny_png(ws: &Path, rel: &str) -> FileRef {
    let abs = ws.join(rel);
    if let Some(p) = abs.parent() {
        fs::create_dir_all(p).expect("mkdir");
    }
    fs::write(&abs, TINY_PNG).expect("write png");
    FileRef {
        path: rel.to_string(),
        sha256: sha256_file(&abs).expect("sha"),
    }
}

#[test]
fn v13_v14_v15_web_watch_chars_bulletin_board_css_and_prefs_isolation() {
    let _guard = serial_guard();
    assert!(is_test_harness_process());
    if std::env::var_os("VCUE_CONFIG_DIR").is_none() {
        assert!(!should_use_user_prefs());
    }

    let ws = scratch_dir("v13_v14_v15_web");
    let face_ref = write_tiny_png(&ws, "sheets/noah_face.png");
    let front_ref = write_tiny_png(&ws, "sheets/noah_front.png");

    let project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: "ch_web".to_string(),
            title: "Web Synthetic".to_string(),
            fps: 24,
            width: 1344,
            height: 768,
            shot_ids: vec!["sh_a5_08".to_string()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: Vec::new(),
        shots: vec![Shot {
            id: "sh_a5_08".to_string(),
            title: "Noah Speaks".to_string(),
            direction: "Noah at doorway".to_string(),
            duration_frames: 120,
            quality_tier: QualityTier::Highlight,
            lines: Vec::new(),
            sheet_ids: vec!["sheet_noah_graying".to_string()],
            selected_take_id: None,
            approved_take_id: None,
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: false,
            part_label: None,
            act_label: Some("Act 5".to_string()),
        }],
        takes: Vec::new(),
        repairs: Vec::new(),
        sheets: vec![Sheet {
            id: "sheet_noah_graying".to_string(),
            character_id: "chr_era1_noah".to_string(),
            age: "graying".to_string(),
            display_name: None,
            age_label: None,
            outfit: "coarse hemp robe".to_string(),
            views: FourViews {
                face: Some(face_ref),
                front: Some(front_ref),
                left: None,
                right: None,
                back: None,
            },
            forbid: Vec::new(),
            locked: false,
        }],
        sets: Vec::new(),
        objects: Vec::new(),
    };
    save_v4_workspace_pair(&ws, &project, &ProjectHistoryV4::new()).expect("save ws");

    let r1 = add_remark(
        &ws,
        "Check face consistency",
        RemarkContext {
            tab: "watch".to_string(),
            shot_id: Some("sh_a5_08".to_string()),
            local_frame: Some(89),
            global_frame: Some(89),
            chapter_time_sec: Some(3.71),
            ..Default::default()
        },
    )
    .expect("remark");
    reply_remark(&ws, &r1.id, "Fixing face now", RemarkStatus::Open).expect("reply");

    let srv = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        auto_port_fallback: true,
        lang_override: Some("ko".to_string()),
        demo: false,
    })
    .expect("start server");
    let port = srv.port();

    // 1. /api/state exposes localized friendly sheet_labels
    let (sc, state_json) = get_json(port, "/api/state");
    assert_eq!(sc, 200);
    assert_eq!(
        state_json["sheet_labels"]["sheet_noah_graying"]["display_name"],
        "노아"
    );
    assert_eq!(
        state_json["sheet_labels"]["sheet_noah_graying"]["age_label"],
        "첫 흰 가닥"
    );

    // 2. /api/v0/watch includes shot characters with face_url & display_name
    let (wc, watch_json) = get_json(port, "/api/v0/watch");
    assert_eq!(wc, 200);
    let chars = watch_json["shots_watch"][0]["characters"]
        .as_array()
        .expect("characters array");
    assert_eq!(chars.len(), 1);
    assert_eq!(chars[0]["display_name"], "노아");
    assert_eq!(chars[0]["age_label"], "첫 흰 가닥");
    assert!(
        chars[0]["face_url"]
            .as_str()
            .unwrap_or("")
            .contains("/api/media/sheets/noah_face.png"),
        "expected face_url for canonical face comparison"
    );

    // 3. CSS fixes V15-1 overlap (no fixed height:100% collapsing .watch-shell; bounded viewport)
    let css_resp = send_http(port, "GET", "/app.css", &[], &[]);
    assert_eq!(css_resp.status, 200);
    let css_body = String::from_utf8_lossy(&css_resp.body);
    assert!(css_body.contains(".watch-stage-row"));
    assert!(css_body.contains(".watch-chars-strip"));
    assert!(css_body.contains(".rem-board-table"));
    assert!(css_body.contains(".vcue-lightbox-img"));
    let watch_shell_block = css_body
        .split(".watch-shell {")
        .nth(1)
        .and_then(|s| s.split('}').next())
        .unwrap_or("");
    assert!(
        !watch_shell_block.contains("height: 100%"),
        ".watch-shell must not pin height:100% (prevents waveform overlapping video/script at 1600x950)"
    );

    // 4. JS contains V13-3 lightbox, V13-4 watch-toggle-chars, and V14 bulletin board pagination
    let js_resp = send_http(port, "GET", "/app.js", &[], &[]);
    assert_eq!(js_resp.status, 200);
    let js_body = String::from_utf8_lossy(&js_resp.body);
    assert!(js_body.contains("open-lightbox"));
    assert!(js_body.contains("watch-toggle-chars"));
    assert!(js_body.contains("watch-board-filter"));
    assert!(js_body.contains("watch-board-page"));
    assert!(js_body.contains("watch-board-toggle"));

    drop(srv);
}
