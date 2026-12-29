//! R50 (`v0.0.30`, User Bug #2 P1) Core regression tests:
//! - Covers all 5 mock `lico` exit codes on `session send`:
//!   - exit 0 + JSON answer -> `"replied"` (error cleared)
//!   - exit 1 + multi-line usage dump (env unset) -> `"delivery_failed"` + concise 1-line reason, `uncertain=false`
//!   - exit 2 (`unknown session`) -> `"delivery_failed"` + concise reason, `uncertain=false`
//!   - exit 3 (`cannot reach the host`) -> `"delivery_failed"` + concise reason, `uncertain=false`
//!   - exit 4 / `"error":"timeout"` -> `"delivered_waiting"` (`lico_error == None`, `uncertain=true`)
//! - Late reply via `reply_remark` AND via `poll_lico_waiting_replies` (`lico input status`)
//!   both transition `"delivered_waiting"` -> `"replied"`.
//! - Startup `reconcile_stale_sending_remarks` converts stale `"sending"` -> `"delivery_failed"`
//!   with `lico_delivery_uncertain = Some(true)` and NEVER auto-resends existing remarks.
//! - Workspace-scoped `--request-id` differs across distinct workspaces (including copied folders!).
//! - Retry ID rules: confirmed rejection (`exit 1/2/3`) increments `_r1`/`_r2` so Lico sends fresh;
//!   uncertain delivery (`exit 4` / interrupted `sending`) reuses the EXACT same `--request-id`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use vcue_core::{
    add_remark, load_remarks, poll_lico_waiting_replies, reconcile_stale_sending_remarks,
    reply_remark, send_remark_to_lico_and_store_reply, workspace_lico_request_id,
};
use vcue_model::{RemarkContext, RemarkStatus, REMARKS_V1_FILENAME};

static SEQ: AtomicU64 = AtomicU64::new(1);
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn temp_ws(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let d = base.join(format!("vcue_r50_core_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

struct EnvRestore {
    saved: Vec<(&'static str, Option<String>)>,
}

impl EnvRestore {
    fn capture(keys: &[&'static str]) -> Self {
        let saved = keys.iter().map(|&k| (k, env::var(k).ok())).collect();
        Self { saved }
    }
}

impl Drop for EnvRestore {
    fn drop(&mut self) {
        for (k, v) in &self.saved {
            match v {
                Some(val) => env::set_var(k, val),
                None => env::remove_var(k),
            }
        }
    }
}

fn write_exec(path: &Path, body: &str) {
    fs::write(path, body).expect("write mock");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod");
    }
}

fn extract_request_id(args_log: &Path) -> String {
    let txt = fs::read_to_string(args_log).expect("read args_log");
    let lines: Vec<&str> = txt.lines().collect();
    for w in lines.windows(2) {
        if w[0] == "--request-id" {
            return w[1].to_string();
        }
    }
    panic!("--request-id not found in:\n{txt}");
}

#[test]
fn r50_all_5_exit_codes_late_replies_and_request_id_retry_rules() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _env = EnvRestore::capture(&["VCUE_LICO_BIN", "LICO_SOCKET", "XDG_RUNTIME_DIR"]);

    let ws = temp_ws("exit_codes");
    let args_log = ws.join("args.log");
    let mock = ws.join("mock_lico.sh");

    // 1. Exit 0 + answer -> replied
    write_exec(
        &mock,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat >/dev/null\nprintf '{{\"answer\":\"Fixed shot 1\"}}\\n'\nexit 0\n",
            args_log.display()
        ),
    );
    env::set_var("VCUE_LICO_BIN", &mock);
    let r1 = add_remark(&ws, "Remark 1", RemarkContext::default()).expect("add r1");
    let ans = send_remark_to_lico_and_store_reply(&ws, &r1.id, "Director", 5).expect("exit 0 ok");
    assert_eq!(ans, "Fixed shot 1");
    let s1 = load_remarks(&ws).expect("load");
    assert_eq!(s1.remarks[0].lico_status.as_deref(), Some("replied"));
    assert_eq!(s1.remarks[0].lico_error, None);

    // 2. Exit 1 + usage dump with socket env unset -> delivery_failed + 1-line reason, uncertain=false
    env::remove_var("LICO_SOCKET");
    env::remove_var("XDG_RUNTIME_DIR");
    write_exec(
        &mock,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat >/dev/null\nprintf 'usage: lico [--socket PATH] <command>\\ngui\\nhelp\\n' >&2\nexit 1\n",
            args_log.display()
        ),
    );
    let r2 = add_remark(&ws, "Remark 2", RemarkContext::default()).expect("add r2");
    assert!(send_remark_to_lico_and_store_reply(&ws, &r2.id, "Director", 5).is_err());
    let rid2_a = extract_request_id(&args_log);
    let s2 = load_remarks(&ws).expect("load");
    assert_eq!(s2.remarks[1].lico_status.as_deref(), Some("delivery_failed"));
    assert_eq!(s2.remarks[1].lico_delivery_uncertain, Some(false));
    let err2 = s2.remarks[1].lico_error.as_deref().expect("lico_error");
    assert!(
        err2.contains("LICO_SOCKET") && !err2.contains('\n') && !err2.contains("usage: lico"),
        "expected 1-line missing env error, got: {err2}"
    );

    // 3. Exit 2 (unknown session) on retry of r2 -> MUST increment request_id (_r1) because exit 1 was confirmed rejection!
    write_exec(
        &mock,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat >/dev/null\necho 'unknown session' >&2\nexit 2\n",
            args_log.display()
        ),
    );
    assert!(send_remark_to_lico_and_store_reply(&ws, &r2.id, "Wrong", 5).is_err());
    let rid2_b = extract_request_id(&args_log);
    assert_ne!(rid2_b, rid2_a, "retry after confirmed rejection must use fresh request_id");
    assert!(rid2_b.ends_with("_r1"), "expected _r1 suffix, got {rid2_b}");
    let s2b = load_remarks(&ws).expect("load");
    assert_eq!(s2b.remarks[1].lico_status.as_deref(), Some("delivery_failed"));
    assert_eq!(s2b.remarks[1].lico_delivery_uncertain, Some(false));
    assert!(s2b.remarks[1]
        .lico_error
        .as_deref()
        .unwrap_or("")
        .contains("unknown session"));

    // 4. Exit 3 (cannot reach host) on r3 -> delivery_failed, uncertain=false -> retry increments _r1!
    write_exec(
        &mock,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat >/dev/null\necho 'cannot reach the host: os error 2' >&2\nexit 3\n",
            args_log.display()
        ),
    );
    let r3 = add_remark(&ws, "Remark 3", RemarkContext::default()).expect("add r3");
    assert!(send_remark_to_lico_and_store_reply(&ws, &r3.id, "Director", 5).is_err());
    let rid3_a = extract_request_id(&args_log);
    let s3 = load_remarks(&ws).expect("load");
    assert_eq!(s3.remarks[2].lico_status.as_deref(), Some("delivery_failed"));
    assert_eq!(s3.remarks[2].lico_delivery_uncertain, Some(false));
    assert!(s3.remarks[2]
        .lico_error
        .as_deref()
        .unwrap_or("")
        .contains("cannot reach Lico host"));

    // Now host recovers -> retry of r3 uses fresh _r1 and succeeds!
    write_exec(
        &mock,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat >/dev/null\nprintf '{{\"answer\":\"Delivered on retry\"}}\\n'\nexit 0\n",
            args_log.display()
        ),
    );
    let ans3 = send_remark_to_lico_and_store_reply(&ws, &r3.id, "Director", 5).expect("retry ok");
    assert_eq!(ans3, "Delivered on retry");
    let rid3_b = extract_request_id(&args_log);
    assert_ne!(rid3_b, rid3_a);
    assert!(rid3_b.ends_with("_r1"));

    // 5. Exit 4 / timeout on r4 -> "delivered_waiting", lico_error=None, uncertain=true!
    write_exec(
        &mock,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat >/dev/null\nprintf '{{\"error\":\"timeout\"}}\\n'\nexit 4\n",
            args_log.display()
        ),
    );
    let r4 = add_remark(&ws, "Remark 4 long turn", RemarkContext::default()).expect("add r4");
    assert!(send_remark_to_lico_and_store_reply(&ws, &r4.id, "Director", 5).is_err());
    let rid4_a = extract_request_id(&args_log);
    let s4 = load_remarks(&ws).expect("load");
    assert_eq!(s4.remarks[3].lico_status.as_deref(), Some("delivered_waiting"));
    assert_eq!(s4.remarks[3].lico_error, None);
    assert_eq!(s4.remarks[3].lico_delivery_uncertain, Some(true));

    // Retrying uncertain delivered_waiting MUST reuse exact same request_id (no duplicate send!)
    write_exec(
        &mock,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n\
             if [ \"$1\" = \"input\" ] && [ \"$2\" = \"status\" ]; then\n\
               printf '{{\"status\":\"done\",\"answer\":\"Late reply via input status\"}}\\n'\n\
               exit 0\n\
             fi\n\
             cat >/dev/null\nprintf '{{\"error\":\"timeout\"}}\\n'\nexit 4\n",
            args_log.display()
        ),
    );
    let _ = send_remark_to_lico_and_store_reply(&ws, &r4.id, "Director", 5);
    assert_eq!(
        extract_request_id(&args_log),
        rid4_a,
        "uncertain retry MUST reuse exact same request_id"
    );

    // Late reply via `poll_lico_waiting_replies` (`lico input status`) -> transitions to replied!
    assert_eq!(poll_lico_waiting_replies(&ws).expect("poll"), 1);
    let s4_replied = load_remarks(&ws).expect("load");
    assert_eq!(s4_replied.remarks[3].lico_status.as_deref(), Some("replied"));
    assert_eq!(
        s4_replied.remarks[3].reply.as_deref(),
        Some("Late reply via input status")
    );

    // Also verify late reply via CLI `reply_remark` transitions delivered_waiting -> replied!
    let r5 = add_remark(&ws, "Remark 5", RemarkContext::default()).expect("add r5");
    let _ = send_remark_to_lico_and_store_reply(&ws, &r5.id, "Director", 5);
    let rep5 = reply_remark(&ws, &r5.id, "Late CLI reply", RemarkStatus::Done).expect("reply");
    assert_eq!(rep5.lico_status.as_deref(), Some("replied"));
    assert_eq!(rep5.lico_error, None);

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r50_workspace_request_ids_differ_even_when_copied_and_reconcile_never_autosends() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _env = EnvRestore::capture(&["VCUE_LICO_BIN"]);

    let ws_a = temp_ws("ws_a");
    let ws_b = temp_ws("ws_b_copy");

    // Same remark ID `rem_0001` in two folders (including copied folder) -> distinct request IDs!
    let id_a = workspace_lico_request_id(&ws_a, "rem_0001", 0);
    let id_b = workspace_lico_request_id(&ws_b, "rem_0001", 0);
    assert_ne!(id_a, id_b, "two workspaces must never share --request-id");
    assert!(id_a.contains("rem_0001") && id_b.contains("rem_0001"));

    // Seed a stuck "sending" remark + a legacy "offline_saved" remark; verify reconcile cleans
    // ONLY "sending" (marking uncertain=true so manual retry reuses ID) and NEVER invokes lico!
    let sent_marker = ws_a.join("should_never_exist.txt");
    let mock = ws_a.join("mock_lico_boom.sh");
    write_exec(
        &mock,
        &format!("#!/bin/sh\ntouch '{}'\nexit 0\n", sent_marker.display()),
    );
    env::set_var("VCUE_LICO_BIN", &mock);

    let r1 = add_remark(&ws_a, "Stuck sending", RemarkContext::default()).expect("r1");
    let r2 = add_remark(&ws_a, "Legacy offline", RemarkContext::default()).expect("r2");
    {
        let mut st = load_remarks(&ws_a).expect("load");
        st.remarks[0].lico_status = Some("sending".to_string());
        st.remarks[0].lico_request_id = Some(id_a.clone());
        st.remarks[1].lico_status = Some("offline_saved".to_string());
        st.save_atomic(ws_a.join(REMARKS_V1_FILENAME)).expect("save");
    }

    let cleaned = reconcile_stale_sending_remarks(&ws_a).expect("reconcile");
    assert_eq!(cleaned, 1);
    assert!(
        !sent_marker.exists(),
        "reconcile_stale_sending_remarks MUST NEVER auto-send existing remarks"
    );
    let after = load_remarks(&ws_a).expect("reload");
    assert_eq!(after.remarks[0].id, r1.id);
    assert_eq!(after.remarks[0].lico_status.as_deref(), Some("delivery_failed"));
    assert_eq!(after.remarks[0].lico_delivery_uncertain, Some(true));
    assert_eq!(after.remarks[0].lico_request_id.as_deref(), Some(id_a.as_str()));
    assert!(after.remarks[0].lico_error.is_some());
    assert_eq!(after.remarks[1].id, r2.id);
    assert_eq!(after.remarks[1].lico_status.as_deref(), Some("offline_saved"));

    let _ = fs::remove_dir_all(&ws_a);
    let _ = fs::remove_dir_all(&ws_b);
}
