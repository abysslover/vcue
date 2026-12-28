//! R9 P1 Regression Tests: Concurrent External-Take Preservation on Web Studio Save (`h3`)
//! without any prior `/api/version` poll, plus Undo semantics verification.

#[allow(dead_code)]
mod common;

use common::{post_json, scratch_dir, serial_guard};
use serde_json::json;
use std::fs;
use std::path::Path;
use vcue_core::v4_sample::{SAMPLE_SHOT1_ID, SAMPLE_SHOT2_ID};
use vcue_core::{create_gen09_sample_project, import_take_for_shot, load_v4_workspace};
use vcue_web::{start_web_server, WebServerConfig};

fn external_import_take(ws: &Path, shot_id: &str, tag: &str) -> String {
    let src = ws.join(format!("ext_web_src_{tag}.mp4"));
    fs::copy(ws.join("media/shot1_base.mp4"), &src).expect("copy sample mp4");
    let item = import_take_for_shot(ws, shot_id, &src, false).expect("external import_take");
    let _ = fs::remove_file(&src);
    item.take_id
}

#[test]
fn r9_h3_web_studio_edit_preserves_externally_added_take_without_prior_poll() {
    let _guard = serial_guard();
    let ws = scratch_dir("r9_h3_web_merge");
    create_gen09_sample_project(&ws).expect("create gen09 sample project");

    let mut srv = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        auto_port_fallback: true,
        lang_override: Some("ko".to_string()),
        demo: false,
    })
    .expect("start web server");
    let port = srv.port();

    // 1. External writer imports a new take on Shot 1 directly on disk BEFORE any /api/version poll.
    let ext_take_1 = external_import_take(&ws, SAMPLE_SHOT1_ID, "line_edit");

    // 2. Client POSTs a dialogue text edit without polling /api/version first.
    let edited_text = "내가 내 무지개를 구름 속에 두었나니 (웹 수정)";
    let (status, resp) = post_json(
        port,
        "/api/line/update",
        &json!({
            "line_idx": 0,
            "text": edited_text,
        }),
    );
    assert_eq!(status, 200, "POST /api/line/update must succeed: {resp}");
    assert_eq!(resp["ok"], json!(true));

    // Verify BOTH the dialogue edit AND the externally added take + selection survive on disk.
    let (disk_after_line, _) = load_v4_workspace(&ws).expect("reload after line edit");
    assert_eq!(
        disk_after_line.lines[0].text, edited_text,
        "web dialogue edit must persist on disk"
    );
    assert!(
        disk_after_line.take(&ext_take_1).is_some(),
        "externally added take '{ext_take_1}' must survive unpolled web dialogue edit"
    );
    assert_eq!(
        disk_after_line
            .shot(SAMPLE_SHOT1_ID)
            .and_then(|s| s.selected_take_id.as_deref()),
        Some(ext_take_1.as_str()),
        "Shot 1 must keep externally updated selected_take_id after web dialogue edit"
    );

    // 3. External writer imports a SECOND take on Shot 1 directly on disk before any /api/version poll,
    //    then client immediately POSTs /api/video/approve for Shot 2.
    let ext_take_2 = external_import_take(&ws, SAMPLE_SHOT1_ID, "shot_approve");
    let (status2, resp2) = post_json(
        port,
        "/api/video/approve",
        &json!({
            "shot_idx": 1,
        }),
    );
    assert_eq!(status2, 200, "POST /api/video/approve must succeed: {resp2}");
    assert_eq!(resp2["ok"], json!(true));

    let (disk_after_approve, _) = load_v4_workspace(&ws).expect("reload after shot approve");
    assert_eq!(
        disk_after_approve
            .shot(SAMPLE_SHOT2_ID)
            .and_then(|s| s.approved_take_id.as_deref()),
        Some("take_shot2_base"),
        "web Shot 2 approval must persist on disk"
    );
    assert!(
        disk_after_approve.take(&ext_take_1).is_some()
            && disk_after_approve.take(&ext_take_2).is_some(),
        "both externally added takes ('{ext_take_1}', '{ext_take_2}') must survive unpolled web shot approval"
    );
    assert_eq!(
        disk_after_approve
            .shot(SAMPLE_SHOT1_ID)
            .and_then(|s| s.selected_take_id.as_deref()),
        Some(ext_take_2.as_str()),
        "Shot 1 must keep latest externally updated selected_take_id '{ext_take_2}'"
    );

    // Also verify the returned /api/shot/approve state JSON already includes ext_take_2!
    let takes_json = resp2["state"]["project"]["takes"]
        .as_array()
        .expect("state.project.takes array");
    assert!(
        takes_json
            .iter()
            .any(|t| t["id"].as_str() == Some(ext_take_2.as_str())),
        "returned web state JSON must include merged external take '{ext_take_2}'"
    );

    srv.shutdown();
    let _ = fs::remove_dir_all(&ws);
}
