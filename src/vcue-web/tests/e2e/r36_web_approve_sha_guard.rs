//! R36 Web & Core approval SHA-256 verification regression tests:
//! - `/api/video/approve` rejects tampered (even same-size/same-mtime bit-flipped) MP4s with 400
//!   and leaves `approved_take_id` unset in memory and on disk.
//! - `/api/video/approve` rejects missing MP4 files with 400.
//! - `/api/video/approve` with a tampered `take_id` override rolls back `selected_take_id` and
//!   rejects with 400.
//! - `/api/video/approve` succeeds (200) for authentic MP4s matching recorded `video.sha256`.
//! - `vcue_core::approve_selected_take` enforces the same centralized SHA-256 verification.

use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::{approve_selected_take, create_gen09_sample_project, load_v4_workspace};
use vcue_model::{ProjectV4, PROJECT_V4_FILENAME};
use vcue_web::{start_web_server, WebServerConfig};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = crate::common::base_temp_dir().join(format!(
        "vcue_r36_web_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir ws");
    dir
}

fn post_json(port: u16, path: &str, body: &Value) -> (u16, Value) {
    let payload = serde_json::to_vec(body).expect("serialize body");
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    s.write_all(req.as_bytes()).expect("write hdr");
    s.write_all(&payload).expect("write body");
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).expect("read");
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("hdr split");
    let hdr = String::from_utf8_lossy(&raw[..split]);
    let status = hdr
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);
    let val = serde_json::from_slice(&raw[split + 4..]).unwrap_or(Value::Null);
    (status, val)
}

#[test]
fn r36_web_and_core_approve_block_tampered_and_missing_mp4_and_allow_authentic() {
    let ws = temp_ws("approve_sha");
    create_gen09_sample_project(&ws).expect("create sample");

    let (mut proj, mut hist) = load_v4_workspace(&ws).expect("load sample");
    let shot_id = proj.chapter.shot_ids[1].clone(); // unapproved shot2
    let sel_id = proj
        .shot(&shot_id)
        .and_then(|s| s.selected_take_id.clone())
        .expect("shot2 selected take");
    assert!(
        proj.shot(&shot_id).unwrap().approved_take_id.is_none(),
        "shot2 should start unapproved"
    );
    let take_rel = proj.take(&sel_id).unwrap().video.path.clone();
    let take_abs = ws.join(&take_rel);
    let orig_bytes = fs::read(&take_abs).expect("read orig mp4");

    // Create a second take on shot2 pointing to a separate MP4 that we'll tamper for override test.
    let alt_rel = "media/shot2_alt_tampered.mp4";
    let alt_abs = ws.join(alt_rel);
    fs::write(&alt_abs, &orig_bytes).expect("write alt mp4");
    let mut alt_take = proj.take(&sel_id).unwrap().clone();
    alt_take.id = format!("{sel_id}_alt");
    alt_take.video.path = alt_rel.to_string();
    let alt_id = alt_take.id.clone();
    proj.takes.push(alt_take);
    proj.save_atomic(&ws.join(PROJECT_V4_FILENAME))
        .expect("save proj");

    // 1. Core `approve_selected_take`: same-size bit-flip MUST be rejected!
    let mut flipped = orig_bytes.clone();
    let mid = flipped.len() / 2;
    flipped[mid] ^= 0xff;
    fs::write(&take_abs, &flipped).expect("write tampered mp4");

    let core_err = approve_selected_take(&ws, &mut proj, &mut hist, &shot_id)
        .expect_err("core approve_selected_take must reject tampered MP4");
    assert!(core_err.contains("SHA-256 mismatch"), "got: {core_err}");
    assert!(proj.shot(&shot_id).unwrap().approved_take_id.is_none());

    // 2. Start Web server and test `/api/video/approve` against tampered MP4 -> 400!
    let server = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        demo: false,
        auto_port_fallback: false,
        lang_override: Some("ko".to_string()),
    })
    .expect("start web server");
    let port = server.port;

    let (st_tamp, body_tamp) = post_json(port, "/api/video/approve", &json!({ "shot_id": shot_id }));
    assert_eq!(st_tamp, 400, "tampered MP4 must return 400, got {body_tamp}");
    let disk_after_tamp = ProjectV4::load(&ws.join(PROJECT_V4_FILENAME)).expect("reload");
    assert!(
        disk_after_tamp.shot(&shot_id).unwrap().approved_take_id.is_none(),
        "approved_take_id must remain None on disk after tampered approve"
    );

    // 3. Missing MP4 -> 400!
    fs::remove_file(&take_abs).expect("remove mp4");
    let (st_miss, body_miss) = post_json(port, "/api/video/approve", &json!({ "shot_id": shot_id }));
    assert_eq!(st_miss, 400, "missing MP4 must return 400, got {body_miss}");
    assert!(
        ProjectV4::load(&ws.join(PROJECT_V4_FILENAME))
            .unwrap()
            .shot(&shot_id)
            .unwrap()
            .approved_take_id
            .is_none()
    );

    // 4. Restore authentic primary MP4, but tamper alt MP4 and request take_id override -> 400
    //    AND selected_take_id must roll back cleanly to sel_id!
    fs::write(&take_abs, &orig_bytes).expect("restore orig mp4");
    fs::write(&alt_abs, &flipped).expect("tamper alt mp4");
    let (st_ov, body_ov) = post_json(
        port,
        "/api/video/approve",
        &json!({ "shot_id": shot_id, "take_id": alt_id }),
    );
    assert_eq!(st_ov, 400, "tampered take_id override must return 400, got {body_ov}");
    let disk_after_ov = ProjectV4::load(&ws.join(PROJECT_V4_FILENAME)).expect("reload");
    assert_eq!(
        disk_after_ov.shot(&shot_id).unwrap().selected_take_id.as_deref(),
        Some(sel_id.as_str()),
        "failed take_id override must not leave selected_take_id mutated"
    );
    assert!(disk_after_ov.shot(&shot_id).unwrap().approved_take_id.is_none());

    // 5. Authentic MP4 -> 200 and persisted on disk!
    let (st_ok, body_ok) = post_json(port, "/api/video/approve", &json!({ "shot_id": shot_id }));
    assert_eq!(st_ok, 200, "authentic MP4 approve must return 200, got {body_ok}");
    let disk_after_ok = ProjectV4::load(&ws.join(PROJECT_V4_FILENAME)).expect("reload");
    assert_eq!(
        disk_after_ok.shot(&shot_id).unwrap().approved_take_id.as_deref(),
        Some(sel_id.as_str())
    );

    drop(server);
    let _ = fs::remove_dir_all(&ws);
}

fn get_text(port: u16, path: &str) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).expect("write hdr");
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).expect("read");
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("hdr split");
    let hdr = String::from_utf8_lossy(&raw[..split]);
    let status = hdr
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);
    (status, String::from_utf8_lossy(&raw[split + 4..]).into_owned())
}

#[test]
fn r42_web_approve_rejects_unseen_take_mismatch_and_button_sends_expected_take_id() {
    let ws = temp_ws("approve_expected_take");
    create_gen09_sample_project(&ws).expect("create sample");

    let (proj, _) = load_v4_workspace(&ws).expect("load sample");
    let shot_id = proj.chapter.shot_ids[1].clone();
    let orig_sel = proj
        .shot(&shot_id)
        .and_then(|s| s.selected_take_id.clone())
        .expect("shot2 selected take");

    let mut server = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        demo: false,
        auto_port_fallback: false,
        lang_override: Some("ko".to_string()),
    })
    .expect("start web server");
    let port = server.port;

    // 1. Verify embedded JS attaches `data-expected-take-id` on the approve button,
    //    sends `expected_take_id` in `/api/video/approve`, and re-renders on error.
    let (js_st, js_body) = get_text(port, "/app.js");
    assert_eq!(js_st, 200);
    assert!(
        js_body.contains("data-expected-take-id="),
        "video-approve button must carry data-expected-take-id"
    );
    assert!(
        js_body.contains("expected_take_id: expectedTakeId"),
        "video-approve handler must send expected_take_id"
    );

    // 2. External process registers and selects `tk_queue_new` on disk while browser still
    //    shows `orig_sel` (e.g. during playback with deferred re-render).
    {
        let (mut p_ext, h_ext) = load_v4_workspace(&ws).expect("reload ext");
        let mut q = p_ext.take(&orig_sel).unwrap().clone();
        q.id = "tk_queue_new".to_string();
        p_ext.takes.push(q);
        p_ext.shot_mut(&shot_id).unwrap().selected_take_id = Some("tk_queue_new".to_string());
        vcue_core::save_v4_workspace_pair(&ws, &p_ext, &h_ext).expect("save ext");
    }

    // 3. Stale `expected_take_id` (orig_sel) MUST return 400 and leave approval & selection untouched!
    let (st_stale, body_stale) = post_json(
        port,
        "/api/video/approve",
        &json!({ "shot_id": shot_id, "expected_take_id": orig_sel }),
    );
    assert_eq!(
        st_stale, 400,
        "approve with stale expected_take_id must return 400, got: {body_stale}"
    );
    let disk_after_stale = ProjectV4::load(&ws.join(PROJECT_V4_FILENAME)).expect("reload disk");
    assert_eq!(
        disk_after_stale
            .shot(&shot_id)
            .unwrap()
            .selected_take_id
            .as_deref(),
        Some("tk_queue_new"),
        "selected_take_id must remain tk_queue_new after refused stale approve"
    );
    assert!(
        disk_after_stale.shot(&shot_id).unwrap().approved_take_id.is_none(),
        "approved_take_id must remain None after refused stale approve"
    );

    // 4. Matching `expected_take_id` (`tk_queue_new`) succeeds with 200 and approves `tk_queue_new`!
    let (st_ok, body_ok) = post_json(
        port,
        "/api/video/approve",
        &json!({ "shot_id": shot_id, "expected_take_id": "tk_queue_new" }),
    );
    assert_eq!(st_ok, 200, "matching expected_take_id must approve: {body_ok}");
    let disk_after_ok = ProjectV4::load(&ws.join(PROJECT_V4_FILENAME)).expect("reload disk ok");
    assert_eq!(
        disk_after_ok
            .shot(&shot_id)
            .unwrap()
            .approved_take_id
            .as_deref(),
        Some("tk_queue_new")
    );

    server.shutdown();
    let _ = fs::remove_dir_all(&ws);
}
