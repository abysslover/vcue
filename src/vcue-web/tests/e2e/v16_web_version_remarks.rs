//! V16 Web Studio E2E tests for Version-Scoped Remarks:
//! - `POST /api/remarks/add` with `about` (`video` / `voice`), `GET /api/remarks` counts match CLI
//! - `import_take_for_shot` moves old video remark to `prior` with playable `old_video_url` (HTTP 200)
//!   while voice remark stays `current`
//! - `POST /api/remarks/resolve` and `POST /api/remarks/carry-forward`
//! - Embedded `/app.js` and `/app.css` ship all V16 UI controls

use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::{dispatch, import_take_for_shot, save_v4_workspace_pair, DispatchOptions};
use vcue_model::{
    Chapter, FileRef, Line, ProjectHistoryV4, ProjectV4, QualityTier, Shot, ShotLineRef, Take,
    TakeOrigin, SCHEMA_PROJECT_V4,
};
use vcue_splice::{synthesize_shot_mp4, SynthTierStyle, SynthVisualSpec};
use vcue_web::{start_web_server, WebServerConfig};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = crate::common::base_temp_dir().join(format!(
        "vcue_v16_web_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir ws");
    dir
}

fn send_http(port: u16, method: &str, path: &str, body: &[u8]) -> (u16, String, Vec<u8>) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    s.write_all(req.as_bytes()).expect("write hdr");
    if !body.is_empty() {
        s.write_all(body).expect("write body");
    }
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).expect("read");
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("hdr sep");
    let hdr = String::from_utf8_lossy(&raw[..split]).to_string();
    let status = hdr
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);
    (status, hdr, raw[split + 4..].to_vec())
}

fn get_json(port: u16, path: &str) -> (u16, Value) {
    let (st, _, body) = send_http(port, "GET", path, &[]);
    (st, serde_json::from_slice(&body).expect("json"))
}

fn post_json(port: u16, path: &str, payload: &Value) -> (u16, Value) {
    let bytes = serde_json::to_vec(payload).expect("ser");
    let (st, _, body) = send_http(port, "POST", path, &bytes);
    (st, serde_json::from_slice(&body).expect("json"))
}

#[test]
fn v16_web_remarks_versioning_old_video_url_and_cli_parity() {
    let ws = temp_ws("web_e2e");
    fs::create_dir_all(ws.join("media/takes")).expect("mkdir takes");
    fs::create_dir_all(ws.join("media/voice")).expect("mkdir voice");

    let v1_rel = "media/takes/sh_01_v1.mp4";
    synthesize_shot_mp4(
        &ws.join(v1_rel),
        &SynthVisualSpec::new(160, 90, 24, 48, 51, SynthTierStyle::Draft, "sh_01_v1"),
    )
    .expect("synth v1");
    let voice_rel = "media/voice/ln_01.wav";
    fs::write(ws.join(voice_rel), b"RIFF0000WAVEfmt ").expect("voice");

    let ch = Chapter {
        schema: "vcue.chapter/v4".to_string(),
        id: "ch_v16_web".to_string(),
        title: "V16 Web Chapter".to_string(),
        fps: 24,
        width: 160,
        height: 90,
        shot_ids: vec!["sh_01".to_string()],
        bgm_regions: Vec::new(),
        bgm_candidates: Vec::new(),
        selected_bgm_candidate_id: None,
        script: Vec::new(),
        bgm_mix: None,
        bgm_dips: Vec::new(),
    };
    let s1 = Shot {
        id: "sh_01".to_string(),
        title: "Shot 1".to_string(),
        direction: "Opening".to_string(),
        duration_frames: 48,
        lines: vec![ShotLineRef {
            line_id: "ln_01".to_string(),
            offset_frames: 0,
        }],
        sheet_ids: Vec::new(),
        selected_take_id: Some("tk_v1".to_string()),
        approved_take_id: None,
        quality_tier: QualityTier::Draft,
        blocking: None,
        first_frames: Vec::new(),
        selected_first_frame_id: None,
        approved_first_frame_id: None,
        no_first_frame: true,
        part_label: None,
        act_label: None,
    };
    let tk = Take {
        id: "tk_v1".to_string(),
        shot_id: "sh_01".to_string(),
        origin: TakeOrigin::Imported,
        video: FileRef::from_file(ws.join(v1_rel), v1_rel).expect("v1 ref"),
        in_frame: 0,
        frame_count: 48,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: Some(QualityTier::Draft),
        first_frame_sha256: None,
    };
    let ln = Line {
        id: "ln_01".to_string(),
        speaker: "Narrator".to_string(),
        text: "Line one".to_string(),
        tts_text: None,
        voice_id: "v_narr".to_string(),
        audio: Some(FileRef::from_file(ws.join(voice_rel), voice_rel).expect("voice ref")),
        audio_text_sha256: None,
        subtitle_only: false,
    };
    let project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: ch,
        shots: vec![s1],
        sheets: Vec::new(),
        lines: vec![ln],
        takes: vec![tk],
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

    // 1. Add video & voice remarks via Web API
    let (sc1, r1) = post_json(
        port,
        "/api/remarks/add",
        &json!({
            "text": "Sky too bright on v1",
            "about": "video",
            "context": { "tab": "watch", "shot_id": "sh_01", "local_frame": 14, "global_frame": 14 }
        }),
    );
    assert_eq!(sc1, 200);
    let r1_id = r1["remark"]["id"].as_str().unwrap().to_string();
    assert_eq!(r1["remark"]["context"]["take_id"], "tk_v1");

    let (sc2, r2) = post_json(
        port,
        "/api/remarks/add",
        &json!({
            "text": "Voice EQ slightly muddy",
            "about": "voice",
            "context": { "tab": "watch", "shot_id": "sh_01", "local_frame": 4, "global_frame": 4 }
        }),
    );
    assert_eq!(sc2, 200);
    assert_eq!(r2["remark"]["about"], "voice");

    // 2. Replace sh_01 with v2 take -> video remark moves to prior, voice survives!
    let v2_src = ws.join("sh_01_v2_src.mp4");
    synthesize_shot_mp4(
        &v2_src,
        &SynthVisualSpec::new(160, 90, 24, 48, 62, SynthTierStyle::Standard, "sh_01_v2"),
    )
    .expect("synth v2");
    import_take_for_shot(&ws, "sh_01", &v2_src, false).expect("import v2");

    let (sc_list, web_rem) = get_json(port, "/api/remarks");
    assert_eq!(sc_list, 200);
    assert_eq!(web_rem["current_count"], 1);
    assert_eq!(web_rem["prior_count"], 1);

    // Verify exact parity with CLI `vcue remarks --json`
    let cli_rem = dispatch(
        "remarks",
        &json!({}),
        &DispatchOptions {
            json: true,
            dry_run: false,
            root: Some(ws.clone()),
        },
    );
    assert!(cli_rem.ok);
    assert_eq!(web_rem["current_count"], cli_rem.data["current_count"]);
    assert_eq!(web_rem["prior_count"], cli_rem.data["prior_count"]);

    // Verify old video URL is present and streams HTTP 200 video/mp4
    let old_url = web_rem["remarks"][0]["old_video_url"]
        .as_str()
        .expect("old_video_url on prior remark");
    assert!(old_url.starts_with("/api/media/"));
    let (mst, mhdr, mbody) = send_http(port, "GET", old_url, &[]);
    assert_eq!(mst, 200);
    assert!(mhdr.to_ascii_lowercase().contains("video/"));
    assert!(!mbody.is_empty());

    // 3. Resolve + Carry Forward via Web API
    let (sc_res, res_json) = post_json(port, "/api/remarks/resolve", &json!({ "id": r1_id }));
    assert_eq!(sc_res, 200);
    assert_eq!(res_json["remark"]["status"], "done");

    let (sc_cf, cf_json) =
        post_json(port, "/api/remarks/carry-forward", &json!({ "id": r1_id }));
    assert_eq!(sc_cf, 200);
    assert_eq!(cf_json["remark"]["parent_remark_id"], r1_id);
    assert_eq!(cf_json["remark"]["text"], "Sky too bright on v1");

    let (_, web_after_cf) = get_json(port, "/api/remarks");
    assert_eq!(web_after_cf["current_count"], 2);
    assert_eq!(web_after_cf["prior_count"], 1);

    // 4. Verify embedded JS/CSS ship V16 endpoints & UI hooks
    let (js_st, _, js_bytes) = send_http(port, "GET", "/app.js", &[]);
    assert_eq!(js_st, 200);
    let js = String::from_utf8_lossy(&js_bytes);
    for needle in [
        "/api/remarks/resolve",
        "/api/remarks/carry-forward",
        "watch-toggle-shot-prior",
        "watch-remark-about",
        "rem-prior-old-video",
        "remarks.board.filter.prior",
    ] {
        assert!(js.contains(needle), "missing V16 hook '{needle}' in /app.js");
    }

    let (css_st, _, css_bytes) = send_http(port, "GET", "/app.css", &[]);
    assert_eq!(css_st, 200);
    let css = String::from_utf8_lossy(&css_bytes);
    assert!(css.contains(".rem-shot-prior-bar"));
    assert!(css.contains(".rem-prior-old-video"));

    srv.shutdown();
}
