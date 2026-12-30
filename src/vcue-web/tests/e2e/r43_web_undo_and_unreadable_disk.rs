//! R43 Web Undo/Redo media preservation (`00076` P1-1 `webundo.sh`) &
//! R42 Web fail-closed unreadable external project refusal (`00074` P2).

use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::{create_gen09_sample_project, load_v4_workspace, save_v4_workspace_pair};
use vcue_model::{FileRef, ProjectV4, Take, TakeOrigin, PROJECT_V4_FILENAME};
use vcue_web::{start_web_server, WebServerConfig};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = crate::common::base_temp_dir().join(format!(
        "vcue_r43_web_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir ws");
    dir
}

fn http_req(port: u16, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
    let payload = body
        .map(|b| serde_json::to_vec(b).expect("serialize body"))
        .unwrap_or_default();
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    let req = if body.is_some() {
        format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        )
    } else {
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
    };
    s.write_all(req.as_bytes()).expect("write hdr");
    if !payload.is_empty() {
        s.write_all(&payload).expect("write body");
    }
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
fn r43_web_undo_redo_preserves_external_takes_and_other_shot_selection() {
    let ws = temp_ws("web_undo");
    create_gen09_sample_project(&ws).expect("create sample");

    let (mut proj, hist) = load_v4_workspace(&ws).expect("load sample");
    let s1 = proj.chapter.shot_ids[0].clone();
    let s2 = proj.chapter.shot_ids[1].clone();
    let s1_orig = proj.shot(&s1).unwrap().selected_take_id.clone().unwrap();
    let s1_alt = format!("{s1}_alt_web");
    let src_rel = proj.take(&s1_orig).unwrap().video.path.clone();
    let alt_rel = format!("media/{s1_alt}.mp4");
    fs::copy(ws.join(&src_rel), ws.join(&alt_rel)).expect("copy alt");
    let vref = FileRef::from_file(ws.join(&alt_rel), &alt_rel).expect("hash alt");
    proj.append_take(Take {
        id: s1_alt.clone(),
        shot_id: s1.clone(),
        origin: TakeOrigin::Imported,
        video: vref,
        in_frame: 0,
        frame_count: 108,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: None,
        first_frame_sha256: None,
    })
    .expect("append alt");
    save_v4_workspace_pair(&ws, &proj, &hist).expect("save seeded");
    let base_takes = proj.takes.len();

    let mut server = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        demo: false,
        auto_port_fallback: false,
        lang_override: Some("ko".to_string()),
    })
    .expect("start web server");
    let port = server.port;

    // 1. Web user selects s1_alt on Shot 1.
    let (st, _) = http_req(
        port,
        "POST",
        "/api/video/select-take",
        Some(&json!({ "shot_id": s1, "take_id": s1_alt })),
    );
    assert_eq!(st, 200);

    // 2. External writer adds `tk_queue_new` on Shot 2 and selects it (plain save, no undo entry)
    //    AND adds `tk_queue_legacy` with a legacy `"배치 GPU 생성"` undo entry.
    {
        let (mut p_ext, mut h_ext) = load_v4_workspace(&ws).expect("load ext");
        let s2_src = p_ext.takes.iter().find(|t| t.shot_id == s2).unwrap().video.path.clone();
        let q1_rel = "media/tk_queue_new.mp4";
        fs::copy(ws.join(&s2_src), ws.join(q1_rel)).expect("copy q1");
        p_ext
            .append_take(Take {
                id: "tk_queue_new".to_string(),
                shot_id: s2.clone(),
                origin: TakeOrigin::Generated,
                video: FileRef::from_file(ws.join(q1_rel), q1_rel).expect("hash q1"),
                in_frame: 0,
                frame_count: 108,
                parent_take_id: None,
                repair_id: None,
                recipe: None,
                quality_tier: None,
                first_frame_sha256: None,
            })
            .expect("append q1");
        let pre = p_ext.clone();
        let q2_rel = "media/tk_queue_legacy.mp4";
        fs::copy(ws.join(&s2_src), ws.join(q2_rel)).expect("copy q2");
        p_ext
            .append_take(Take {
                id: "tk_queue_legacy".to_string(),
                shot_id: s2.clone(),
                origin: TakeOrigin::Generated,
                video: FileRef::from_file(ws.join(q2_rel), q2_rel).expect("hash q2"),
                in_frame: 0,
                frame_count: 108,
                parent_take_id: None,
                repair_id: None,
                recipe: None,
                quality_tier: None,
                first_frame_sha256: None,
            })
            .expect("append q2");
        p_ext.shot_mut(&s2).unwrap().selected_take_id = Some("tk_queue_legacy".to_string());
        h_ext.push_undo(format!("배치 GPU 생성: {s2} (tk_queue_legacy)"), pre);
        save_v4_workspace_pair(&ws, &p_ext, &h_ext).expect("save ext");
    }

    // 3. Poll `/api/version` then call `POST /api/undo` -> Shot 1 reverts, both queue takes & Shot 2 selection survive!
    let (vst, _) = http_req(port, "GET", "/api/version", None);
    assert_eq!(vst, 200);

    let (ust, ubody) = http_req(port, "POST", "/api/undo", Some(&json!({})));
    assert_eq!(ust, 200, "web undo failed: {ubody}");
    let disk = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load disk after undo");
    assert_eq!(disk.takes.len(), base_takes + 2, "web Undo must preserve both queue takes");
    assert_eq!(disk.shot(&s1).unwrap().selected_take_id.as_deref(), Some(s1_orig.as_str()));
    assert_eq!(
        disk.shot(&s2).unwrap().selected_take_id.as_deref(),
        Some("tk_queue_legacy"),
        "web Undo must preserve Shot 2 queue selection"
    );

    // 4. `POST /api/redo` restores Shot 1 -> s1_alt while keeping queue takes & Shot 2 selection!
    let (rst, rbody) = http_req(port, "POST", "/api/redo", Some(&json!({})));
    assert_eq!(rst, 200, "web redo failed: {rbody}");
    let disk2 = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load disk after redo");
    assert_eq!(disk2.takes.len(), base_takes + 2);
    assert_eq!(disk2.shot(&s1).unwrap().selected_take_id.as_deref(), Some(s1_alt.as_str()));
    assert_eq!(disk2.shot(&s2).unwrap().selected_take_id.as_deref(), Some("tk_queue_legacy"));

    server.shutdown();
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r47_web_import_video_and_first_frame_undo_reverts_user_item_while_keeping_queue() {
    let ws = temp_ws("web_user_media_undo");
    create_gen09_sample_project(&ws).expect("create sample");
    let (proj, _) = load_v4_workspace(&ws).expect("load sample");
    let s1 = proj.chapter.shot_ids[0].clone();
    let s2 = proj.chapter.shot_ids[1].clone();
    let orig_s1 = proj.shot(&s1).unwrap().selected_take_id.clone().unwrap();
    let ext_mp4 = ws.join("ext_web_import.mp4");
    fs::copy(ws.join(&proj.take(&orig_s1).unwrap().video.path), &ext_mp4).expect("copy mp4");

    let mut server = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        demo: false,
        auto_port_fallback: false,
        lang_override: Some("ko".to_string()),
    })
    .expect("start web server");
    let port = server.port;

    // 1. Web Import Video -> adds take & selects it on s1.
    let (st_imp, body_imp) = http_req(
        port,
        "POST",
        "/api/video/import",
        Some(&json!({ "shot_id": s1, "src_path": ext_mp4.to_string_lossy() })),
    );
    assert_eq!(st_imp, 200, "web import failed: {body_imp}");
    let imported_tid = ProjectV4::load(ws.join(PROJECT_V4_FILENAME))
        .unwrap()
        .shot(&s1)
        .unwrap()
        .selected_take_id
        .clone()
        .unwrap();
    assert_ne!(imported_tid, orig_s1);

    // 2. External queue adds `tk_q_web` on s2 and selects it.
    {
        let (mut p_ext, h_ext) = load_v4_workspace(&ws).expect("load ext");
        let s2_src = p_ext.takes.iter().find(|t| t.shot_id == s2).unwrap().video.path.clone();
        let q_rel = "media/tk_q_web.mp4";
        fs::copy(ws.join(&s2_src), ws.join(q_rel)).expect("copy q");
        p_ext
            .append_take(Take {
                id: "tk_q_web".to_string(),
                shot_id: s2.clone(),
                origin: TakeOrigin::Generated,
                video: FileRef::from_file(ws.join(q_rel), q_rel).expect("hash q"),
                in_frame: 0,
                frame_count: 108,
                parent_take_id: None,
                repair_id: None,
                recipe: None,
                quality_tier: None,
                first_frame_sha256: None,
            })
            .expect("append q");
        p_ext.shot_mut(&s2).unwrap().selected_take_id = Some("tk_q_web".to_string());
        save_v4_workspace_pair(&ws, &p_ext, &h_ext).expect("save ext");
    }

    // 3. Web Undo -> reverts ONLY imported_tid on s1 while keeping tk_q_web on s2!
    let (st_u, body_u) = http_req(port, "POST", "/api/undo", Some(&json!({})));
    assert_eq!(st_u, 200, "web undo failed: {body_u}");
    let d_u = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load d_u");
    assert!(d_u.take(&imported_tid).is_none(), "web import take must be undone");
    assert_eq!(d_u.shot(&s1).unwrap().selected_take_id.as_deref(), Some(orig_s1.as_str()));
    assert!(d_u.take("tk_q_web").is_some(), "queue take must survive web import Undo");
    assert_eq!(d_u.shot(&s2).unwrap().selected_take_id.as_deref(), Some("tk_q_web"));

    // 4. Web Redo -> restores imported_tid on s1 while keeping tk_q_web on s2!
    let (st_r, body_r) = http_req(port, "POST", "/api/redo", Some(&json!({})));
    assert_eq!(st_r, 200, "web redo failed: {body_r}");
    let d_r = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load d_r");
    assert!(d_r.take(&imported_tid).is_some(), "web import take must return on Redo");
    assert_eq!(d_r.shot(&s1).unwrap().selected_take_id.as_deref(), Some(imported_tid.as_str()));
    assert!(d_r.take("tk_q_web").is_some());

    server.shutdown();
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r42_web_refuses_to_overwrite_unreadable_modified_project_on_disk() {
    let ws = temp_ws("web_unreadable");
    create_gen09_sample_project(&ws).expect("create sample");
    let proj_path = ws.join(PROJECT_V4_FILENAME);
    let (proj, _) = load_v4_workspace(&ws).expect("load sample");
    let s2 = proj.chapter.shot_ids[1].clone();

    let mut server = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        demo: false,
        auto_port_fallback: false,
        lang_override: Some("ko".to_string()),
    })
    .expect("start web server");
    let port = server.port;

    // External newer VCUE writes an unknown field into vcue_project.json.
    let mut val: Value =
        serde_json::from_str(&fs::read_to_string(&proj_path).expect("read json")).expect("parse");
    val.as_object_mut()
        .unwrap()
        .insert("unknown_future_v5_field".to_string(), json!({ "v": 1 }));
    let future_bytes = serde_json::to_vec_pretty(&val).expect("serialize");
    fs::write(&proj_path, &future_bytes).expect("write future json");

    // Trigger `/api/version` then attempt `/api/video/approve` -> MUST return 400 and NOT overwrite disk!
    let _ = http_req(port, "GET", "/api/version", None);
    let (st, body) = http_req(
        port,
        "POST",
        "/api/video/approve",
        Some(&json!({ "shot_id": s2 })),
    );
    assert_eq!(st, 400, "approve must fail closed when modified disk project is unreadable: {body}");
    assert_eq!(
        fs::read(&proj_path).expect("read disk after refusal"),
        future_bytes,
        "unreadable on-disk vcue_project.json must stay byte-for-byte untouched"
    );

    server.shutdown();
    let _ = fs::remove_dir_all(&ws);
}
