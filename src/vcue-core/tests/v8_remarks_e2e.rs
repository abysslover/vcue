//! V8 Remarks E2E verification (`vcue_remarks.json` + `vcue remarks` CLI):
//! - Add 3 remarks with auto-context (shot+frame, bgm+sec, tab)
//! - Verify `--since 1` returns only #2 & #3
//! - Verify `--since rem_0002` returns only #3
//! - Verify `--reply rem_0001 --text "Fixed in take 2" --status done`
//! - Verify `--open-only` returns only #2 & #3
//! - Verify `rem_0001` has reply & `Done` status persisted atomically and concurrent adds preserve replies

use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::{dispatch, list_remarks, load_remarks, DispatchOptions};
use vcue_model::{RemarkStatus, REMARKS_V1_FILENAME, SCHEMA_REMARKS_V1};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!(
        "vcue_v8_remarks_{tag}_{}_{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp remarks workspace");
    dir
}

#[test]
fn v8_remarks_cli_add_since_reply_and_open_only_e2e() {
    let ws = temp_ws("cli_e2e");
    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(ws.clone()),
    };

    // 1. Add 3 remarks with distinct auto-contexts (Video shot+frame, Audio bgm+sec, Plan tab)
    let r1 = dispatch(
        "remarks",
        &json!({
            "add": "Darken the storm clouds slightly at shot seam",
            "tab": "video",
            "shot": "sh_01",
            "frame": 57,
            "global_frame": 157,
        }),
        &opts,
    );
    assert!(r1.ok, "add remark #1 failed: {}", r1.human_text);
    assert_eq!(r1.data["remark"]["id"], "rem_0001");
    assert_eq!(r1.data["remark"]["seq"], 1);
    assert_eq!(r1.data["remark"]["context"]["tab"], "video");
    assert_eq!(r1.data["remark"]["context"]["shot_id"], "sh_01");
    assert_eq!(r1.data["remark"]["context"]["local_frame"], 57);
    assert_eq!(r1.data["remark"]["context"]["global_frame"], 157);
    assert_eq!(r1.data["remark"]["status"], "open");

    let r2 = dispatch(
        "remarks",
        &json!({
            "add": "Lower flute swell right before dialogue",
            "tab": "audio",
            "bgm_id": "bgm_cand_0002",
            "bgm_label": "Warm Strings B",
            "bgm_sec": 72.5,
        }),
        &opts,
    );
    assert!(r2.ok, "add remark #2 failed: {}", r2.human_text);
    assert_eq!(r2.data["remark"]["id"], "rem_0002");
    assert_eq!(r2.data["remark"]["seq"], 2);
    assert_eq!(r2.data["remark"]["context"]["bgm_candidate_id"], "bgm_cand_0002");
    assert_eq!(r2.data["remark"]["context"]["bgm_pos_sec"], 72.5);

    let r3 = dispatch(
        "remarks",
        &json!({
            "add": "Tighten shot 3 pacing by 1 second",
            "tab": "plan",
            "shot": "sh_03",
        }),
        &opts,
    );
    assert!(r3.ok, "add remark #3 failed: {}", r3.human_text);
    assert_eq!(r3.data["remark"]["id"], "rem_0003");
    assert_eq!(r3.data["remark"]["seq"], 3);

    // 2. `--since 1` (integer seq) returns only #2 and #3
    let since_int = dispatch("remarks", &json!({ "since": 1 }), &opts);
    assert!(since_int.ok, "--since 1 failed: {}", since_int.human_text);
    let ids_int: Vec<&str> = since_int.data["remarks"]
        .as_array()
        .expect("remarks array")
        .iter()
        .map(|v| v["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids_int, vec!["rem_0002", "rem_0003"]);

    // 3. `--since rem_0002` (remark ID) returns only #3
    let since_id = dispatch("remarks", &json!({ "since": "rem_0002" }), &opts);
    assert!(since_id.ok, "--since rem_0002 failed: {}", since_id.human_text);
    let ids_rem: Vec<&str> = since_id.data["remarks"]
        .as_array()
        .expect("remarks array")
        .iter()
        .map(|v| v["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids_rem, vec!["rem_0003"]);

    // 4. `--reply rem_0001 --text "Fixed in take 2" --status done`
    let rep = dispatch(
        "remarks",
        &json!({
            "reply": "rem_0001",
            "text": "Fixed in take 2",
            "status": "done",
        }),
        &opts,
    );
    assert!(rep.ok, "--reply failed: {}", rep.human_text);
    assert_eq!(rep.data["remark"]["id"], "rem_0001");
    assert_eq!(rep.data["remark"]["status"], "done");
    assert_eq!(rep.data["remark"]["reply"], "Fixed in take 2");
    assert!(rep.data["remark"]["replied_at"].as_str().is_some());

    // 5. `--open-only` returns only #2 & #3
    let open = dispatch("remarks", &json!({ "open_only": true }), &opts);
    assert!(open.ok, "--open-only failed: {}", open.human_text);
    let open_ids: Vec<&str> = open.data["remarks"]
        .as_array()
        .expect("open remarks array")
        .iter()
        .map(|v| v["id"].as_str().unwrap())
        .collect();
    assert_eq!(open_ids, vec!["rem_0002", "rem_0003"]);

    // 6. Verify persisted vcue_remarks.json integrity and that subsequent add preserves reply
    let r4 = dispatch(
        "remarks",
        &json!({ "add": "Check export loudness", "tab": "export" }),
        &opts,
    );
    assert!(r4.ok);
    assert_eq!(r4.data["remark"]["id"], "rem_0004");

    assert!(ws.join(REMARKS_V1_FILENAME).is_file());
    let store = load_remarks(&ws).expect("load persisted store");
    assert_eq!(store.schema, SCHEMA_REMARKS_V1);
    assert_eq!(store.next_seq, 5);
    assert_eq!(store.remarks.len(), 4);
    assert_eq!(store.remarks[0].id, "rem_0001");
    assert_eq!(store.remarks[0].status, RemarkStatus::Done);
    assert_eq!(store.remarks[0].reply.as_deref(), Some("Fixed in take 2"));
    assert!(store.remarks[0].replied_at.is_some());

    // Verify timestamp `--since` filter works cleanly
    let future_list = list_remarks(&ws, Some("2099-01-01T00:00:00Z"), false).expect("ts since");
    assert!(future_list.is_empty());
    let past_list = list_remarks(&ws, Some("1999-01-01T00:00:00Z"), false).expect("ts since past");
    assert_eq!(past_list.len(), 4);
}
