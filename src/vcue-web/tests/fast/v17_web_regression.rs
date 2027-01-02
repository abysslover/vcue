//! V17 Web Studio regression tests:
//! - #4 Cross-cut range loop advances to next shot when `cur.end_frame <= re`
//! - #5 `jumpToRemark` scrolls `#watch-viewport` into view
//! - #6 Multi-line `<textarea id="watch-remark-input">` with `ev.isComposing` guard
//! - #7 Local time formatter (`new Date(s)`)
//! - #8 `isEditableTarget` allows Spacebar after `<input type="range">` volume slider
//! - #9 `/api/v0/watch` returns localized `speaker_display` (no raw `chr_era1_*` in UI)
//! - #11 `remarks.board.empty_filtered` key present when filter matches 0 rows

use serde_json::Value;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::save_v4_workspace_pair;
use vcue_model::{
    Chapter, FourViews, ProjectHistoryV4, ProjectV4, QualityTier, ScriptEntry, Sheet, Shot,
    SCHEMA_PROJECT_V4,
};
use vcue_web::{start_web_server, WebServerConfig};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "vcue_v17_web_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir ws");
    dir
}

fn send_http(port: u16, method: &str, path: &str) -> (u16, Vec<u8>) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    let req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).expect("write");
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).expect("read");
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("hdr");
    let hdr = String::from_utf8_lossy(&raw[..split]);
    let status = hdr
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);
    (status, raw[split + 4..].to_vec())
}

#[test]
fn v17_web_watch_speaker_display_and_js_fixes() {
    let ws = temp_ws("web_e2e");
    let project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_v17_web".to_string(),
            title: "V17 Web".to_string(),
            fps: 24,
            width: 320,
            height: 180,
            shot_ids: vec!["sh_01".to_string()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: vec![
                ScriptEntry {
                    id: "sc_1".to_string(),
                    verse: Some("9:1".to_string()),
                    speaker: "chr_era1_shem".to_string(),
                    say: String::new(),
                    shot_id: Some("sh_01".to_string()),
                    text: "Sample line".to_string(),
                    part_label: None,
                    act_label: Some("1막".to_string()),
                    adapted: false,
                },
                ScriptEntry {
                    id: "sc_2".to_string(),
                    verse: Some("9:2".to_string()),
                    speaker: "god".to_string(),
                    say: String::new(),
                    shot_id: Some("sh_01".to_string()),
                    text: "Divine line".to_string(),
                    part_label: None,
                    act_label: Some("1막".to_string()),
                    adapted: false,
                },
                ScriptEntry {
                    id: "sc_3".to_string(),
                    verse: Some("9:3".to_string()),
                    speaker: "noah".to_string(),
                    say: String::new(),
                    shot_id: Some("sh_01".to_string()),
                    text: "Noah line".to_string(),
                    part_label: None,
                    act_label: Some("1막".to_string()),
                    adapted: false,
                },
            ],
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        shots: vec![Shot {
            id: "sh_01".to_string(),
            title: "Shot 1".to_string(),
            direction: "Test".to_string(),
            duration_frames: 48,
            lines: Vec::new(),
            sheet_ids: vec!["sheet_shem".to_string()],
            selected_take_id: None,
            approved_take_id: None,
            quality_tier: QualityTier::Draft,
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: true,
            part_label: None,
            act_label: Some("1막".to_string()),
        }],
        sheets: vec![Sheet {
            id: "sheet_shem".to_string(),
            character_id: "chr_era1_shem".to_string(),
            age: "young33".to_string(),
            display_name: Some("셈".to_string()),
            age_label: Some("청년".to_string()),
            outfit: "겉옷".to_string(),
            views: FourViews::default(),
            locked: false,
            forbid: Vec::new(),
        }],
        lines: Vec::new(),
        takes: Vec::new(),
        repairs: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    save_v4_workspace_pair(&ws, &project, &ProjectHistoryV4::new()).expect("save ws");

    let mut srv = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        auto_port_fallback: true,
        lang_override: Some("ko".to_string()),
        demo: false,
    })
    .expect("start web");
    let port = srv.port();

    // V17 #9 & V17b B: /api/v0/watch script carries friendly localized speaker_display
    let (st, body) = send_http(port, "GET", "/api/v0/watch");
    assert_eq!(st, 200);
    let watch: Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(watch["script"][0]["speaker_display"], "셈");
    assert_eq!(watch["script"][1]["speaker_display"], "하나님");
    assert_eq!(watch["script"][2]["speaker_display"], "노아");

    // Verify all V17 + V17b fixes present in embedded /app.js
    let (jst, jbytes) = send_http(port, "GET", "/app.js");
    assert_eq!(jst, 200);
    let js = String::from_utf8_lossy(&jbytes);
    for needle in [
        "cur.end_frame <= re",
        "vp.scrollIntoView",
        "<textarea id=\"watch-remark-input\"",
        "ev.isComposing",
        "new Date(s)",
        "[\"range\", \"button\", \"checkbox\", \"radio\"",
        "speaker_display",
        "remarks.board.empty_filtered",
        "common.play",
        "common.save",
        "header.undo",
        "header.redo",
        "video.review.badge_full",
        "video.review.clear_range",
        "video.review.copy_ref",
        "video.review.jump_btn",
        "S.pendingFocusRemark",
    ] {
        assert!(js.contains(needle), "missing V17 fix '{needle}' in /app.js");
    }

    srv.shutdown();
}
