//! Fast integration tests for `3. Objects` REST API (`/api/v0/objects`) and embedded UI bundle.

use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::{add_object, save_v4_workspace_pair, AddObjectInput};
use vcue_model::{
    Chapter, ObjectCategory, ProjectHistoryV4, ProjectV4, QualityTier, Shot, SCHEMA_PROJECT_V4,
};
use vcue_web::{start_web_server, WebServerConfig};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let d = base.join(format!("vcue_web_objects_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir temp_ws");
    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: "ch_web_obj".to_string(),
            title: "Web Objects Test".to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids: vec!["shot_01".to_string()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        lines: Vec::new(),
        shots: vec![Shot {
            id: "shot_01".to_string(),
            title: "Opening Shot".to_string(),
            direction: "Wide valley view.".to_string(),
            duration_frames: 96,
            lines: Vec::new(),
            sheet_ids: Vec::new(),
            selected_take_id: None,
            approved_take_id: None,
            quality_tier: QualityTier::Standard,
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: false,
            part_label: None,
            act_label: None,
        }],
        takes: Vec::new(),
        repairs: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    save_v4_workspace_pair(&d, &proj, &ProjectHistoryV4::new()).expect("save ws");
    d
}

fn minimal_png_bytes() -> Vec<u8> {
    let mut b = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    // IHDR length = 13
    b.extend_from_slice(&13u32.to_be_bytes());
    b.extend_from_slice(b"IHDR");
    b.extend_from_slice(&4u32.to_be_bytes()); // width = 4
    b.extend_from_slice(&2u32.to_be_bytes()); // height = 2
    b.extend_from_slice(&[8, 2, 0, 0, 0, 0, 0, 0, 0]);
    b
}

fn http_raw(port: u16, method: &str, path: &str, body: Option<&Value>) -> (u16, String) {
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
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, payload) = text.split_once("\r\n\r\n").expect("split http response");
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    (status, payload.to_string())
}

fn http_json(port: u16, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
    let (status, payload) = http_raw(port, method, path, body);
    let val: Value = serde_json::from_str(&payload).unwrap_or_else(|_| json!({"raw": payload}));
    (status, val)
}

#[test]
fn web_objects_api_roundtrip_and_external_reload() {
    let ws = temp_ws("api");
    let sample_png = ws.join("src_altar.png");
    fs::write(&sample_png, minimal_png_bytes()).expect("write png");

    let mut srv = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        auto_port_fallback: true,
        lang_override: Some("en".to_string()),
        demo: false,
    })
    .expect("start web server");
    let port = srv.port();

    // Initially empty
    let (st, list0) = http_json(port, "GET", "/api/v0/objects", None);
    assert_eq!(st, 200, "GET empty objects failed: {list0}");
    assert_eq!(list0["count"], 0);
    assert_eq!(list0["providers"].as_array().map(|a| a.len()), Some(3));

    // Add object via POST /api/v0/objects
    let (st, added) = http_json(
        port,
        "POST",
        "/api/v0/objects",
        Some(&json!({
            "name": "Stone Altar",
            "category": "sacred",
            "description": "Limestone altar on wet ridge",
            "prompt": "ancient stone altar after rain, isolated prop",
            "state_variants": ["dry", "wet"]
        })),
    );
    assert_eq!(st, 200, "POST add failed: {added}");
    let oid = added["object"]["id"].as_str().expect("object id").to_string();
    assert_eq!(added["object"]["category"], "sacred");
    assert_eq!(added["state"]["project"]["objects"].as_array().map(|a| a.len()), Some(1));

    // Update object fields
    let (st, updated) = http_json(
        port,
        "POST",
        "/api/v0/objects/update",
        Some(&json!({
            "object_id": oid,
            "name": "Covenant Stone Altar",
            "category": "building"
        })),
    );
    assert_eq!(st, 200, "update failed: {updated}");
    assert_eq!(updated["object"]["name"], "Covenant Stone Altar");
    assert_eq!(updated["object"]["category"], "building");

    // Lock object
    let (st, locked) = http_json(
        port,
        "POST",
        "/api/v0/objects/lock",
        Some(&json!({ "object_id": oid, "locked": true })),
    );
    assert_eq!(st, 200, "lock failed: {locked}");
    assert_eq!(locked["locked"], true);

    // Link shot
    let (st, linked) = http_json(
        port,
        "POST",
        "/api/v0/objects/link-shot",
        Some(&json!({ "object_id": oid, "shot_id": "shot_01" })),
    );
    assert_eq!(st, 200, "link failed: {linked}");
    assert_eq!(linked["linked"], true);
    assert_eq!(linked["shot_ids"], json!(["shot_01"]));

    // Import reference image
    let (st, ref_res) = http_json(
        port,
        "POST",
        "/api/v0/objects/add-ref",
        Some(&json!({
            "object_id": oid,
            "label": "Front Master",
            "src_path": sample_png.to_string_lossy()
        })),
    );
    assert_eq!(st, 200, "add-ref failed: {ref_res}");
    assert_eq!(ref_res["reference"]["width"], 4);
    assert_eq!(ref_res["reference"]["height"], 2);

    // Create generation request and verify emitted job JSON
    let (st, req_res) = http_json(
        port,
        "POST",
        "/api/v0/objects/request",
        Some(&json!({
            "object_id": oid,
            "provider": "qwen-edit",
            "notes": "Add moss detail"
        })),
    );
    assert_eq!(st, 200, "request gen failed: {req_res}");
    let job_rel = req_res["job_path"].as_str().expect("job_path");
    assert!(ws.join(job_rel).is_file(), "missing emitted job JSON at {job_rel}");
    assert_eq!(req_res["request"]["provider"], "qwen-edit");

    // Validation errors
    let (st, _bad) = http_json(
        port,
        "POST",
        "/api/v0/objects/request",
        Some(&json!({ "object_id": oid, "provider": "invalid-engine" })),
    );
    assert_eq!(st, 400);

    // External CLI/core mutation is immediately visible on GET /api/v0/objects
    add_object(
        &ws,
        &AddObjectInput {
            id: Some("obj_cloak".to_string()),
            name: "Hemp Cloak".to_string(),
            category: ObjectCategory::GarmentCloth,
            description: "Coarse cloak".to_string(),
            prompt: "coarse woven cloak turnaround".to_string(),
            state_variants: Vec::new(),
            linked_set_id: None,
            shot_ids: Vec::new(),
        },
    )
    .expect("external add_object");

    let (st, list_all) = http_json(port, "GET", "/api/v0/objects", None);
    assert_eq!(st, 200);
    assert_eq!(list_all["count"], 2);

    let (st, list_cloth) = http_json(port, "GET", "/api/v0/objects?category=garment_cloth", None);
    assert_eq!(st, 200);
    assert_eq!(list_cloth["count"], 1);
    assert_eq!(list_cloth["objects"][0]["id"], "obj_cloak");

    // Embedded /app.js serves Objects tab cleanly with zero U+00B7
    let (st, js) = http_raw(port, "GET", "/app.js", None);
    assert_eq!(st, 200);
    assert!(js.contains("renderObjectsTab"));
    assert!(js.contains("handleObjectsAction"));
    assert!(js.contains("/api/v0/objects"));
    assert!(js.contains("3. Objects"));
    assert!(js.contains("4. Blocking"));
    assert!(!js.contains('\u{00B7}'), "U+00B7 found in embedded /app.js");

    srv.shutdown();
    let _ = fs::remove_dir_all(&ws);
}
