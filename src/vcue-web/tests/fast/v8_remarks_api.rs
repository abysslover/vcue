//! V8 Remarks Web Studio REST API verification (`/api/remarks`, `/api/remarks/add`, `/api/remarks/reply`).

use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::save_v4_workspace_pair;
use vcue_model::{Chapter, ProjectHistoryV4, ProjectV4, SCHEMA_PROJECT_V4};
use vcue_web::{start_web_server, WebServerConfig};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let d = base.join(format!("vcue_web_remarks_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir temp_ws");
    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: "ch_web_rem".to_string(),
            title: "Web Remarks Test".to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids: Vec::new(),
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        lines: Vec::new(),
        shots: Vec::new(),
        takes: Vec::new(),
        repairs: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    save_v4_workspace_pair(&d, &proj, &ProjectHistoryV4::new()).expect("save ws");
    d
}

fn http_json(port: u16, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect web server");
    let body_bytes = body
        .map(|b| serde_json::to_vec(b).expect("encode json"))
        .unwrap_or_default();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body_bytes.len()
    );
    stream.write_all(req.as_bytes()).expect("write header");
    if !body_bytes.is_empty() {
        stream.write_all(&body_bytes).expect("write body");
    }
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    let text = String::from_utf8_lossy(&raw);
    let (head, payload) = text.split_once("\r\n\r\n").expect("split http response");
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let val: Value = serde_json::from_str(payload).unwrap_or_else(|_| json!({"raw": payload}));
    (status, val)
}

#[test]
fn web_api_remarks_add_list_since_and_reply_roundtrip() {
    let ws = temp_ws("api");
    let mut srv = start_web_server(WebServerConfig {
        workspace_dir: ws,
        port: 0,
        auto_port_fallback: true,
        lang_override: Some("en".to_string()),
        demo: false,
    })
    .expect("start web server");
    let port = srv.port();

    let (st, v1) = http_json(
        port,
        "POST",
        "/api/remarks/add",
        Some(&json!({
            "text": "Check audio ducking",
            "tab": "audio",
            "bgm_candidate_id": "bgm_cand_0001",
            "bgm_pos_sec": 12.5
        })),
    );
    assert_eq!(st, 200, "add #1 failed: {v1}");
    assert_eq!(v1["remark"]["id"], "rem_0001");

    let (st, v2) = http_json(
        port,
        "POST",
        "/api/remarks/add",
        Some(&json!({
            "text": "Brighten face keyframe",
            "tab": "video",
            "shot_id": "sh_01",
            "local_frame": 14,
            "global_frame": 14
        })),
    );
    assert_eq!(st, 200, "add #2 failed: {v2}");
    assert_eq!(v2["remark"]["id"], "rem_0002");

    let (st, rep) = http_json(
        port,
        "POST",
        "/api/remarks/reply",
        Some(&json!({
            "id": "rem_0001",
            "reply": "Adjusted ducking to -14dB",
            "status": "done"
        })),
    );
    assert_eq!(st, 200, "reply failed: {rep}");
    assert_eq!(rep["remark"]["status"], "done");
    assert_eq!(rep["remark"]["reply"], "Adjusted ducking to -14dB");

    let (st, open) = http_json(port, "GET", "/api/remarks?open_only=1", None);
    assert_eq!(st, 200);
    assert_eq!(open["count"], 1);
    assert_eq!(open["remarks"][0]["id"], "rem_0002");

    let (st, since) = http_json(port, "GET", "/api/remarks?since=rem_0001", None);
    assert_eq!(st, 200);
    assert_eq!(since["count"], 1);
    assert_eq!(since["remarks"][0]["id"], "rem_0002");

    srv.shutdown();
}
