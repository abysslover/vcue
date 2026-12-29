//! R50 (`v0.0.31`, User Bug #2 P1 + 0.0.30 review fixes) Core regression tests:
//! - Realistic `lico 0.11.0` CLI output (matching `17_lico/components/cli/src/session_cli.rs`):
//!   - Always prints `request id <rid>` to stderr on `session send`; NEVER leaks that line into `lico_error`!
//!   - Exit 0 + JSON `{"ok":1,...,"status":"completed","answer":"..."}` -> `"replied"`
//!   - Exit 1 + usage dump (socket env unset) -> `"delivery_failed"` + 1-line reason, `uncertain=false`
//!   - Exit 2 pre-delivery (`unknown session` or `{"ok":0,"error":"session_disconnected"}` without `status`)
//!     -> `"delivery_failed"` + clean reason (`session_disconnected`, NOT `request id ...`), `uncertain=false`, retry increments `_r1`
//!   - Exit 2 post-delivery (`{"ok":0,"session":...,"request_id":...,"status":"stopped"|"failed","answer":"","notes":[...]}`)
//!     -> `"delivered_interrupted"` (`uncertain=true`), NEVER classified as `delivery_failed` and NEVER allocates `_r1`!
//!   - Exit 3 (`cannot reach the host`) -> `"delivery_failed"`, `uncertain=false`, retry increments `_r1`
//!   - Exit 4 (`{"ok":0,"error":"timeout",...,"status":"timeout"}`) -> `"delivered_waiting"`, `uncertain=true`
//! - `spawn_lico_remark_send` passes `--timeout 600` (matching Lico `MAX_WAIT_TIMEOUT_S`).
//! - Late replies via `reply_remark` transition both `"delivered_waiting"` and `"delivered_interrupted"` -> `"replied"`.
//! - Startup `reconcile_stale_sending_remarks` cleans `"sending"` -> `"delivery_failed"` (`uncertain=true`) without auto-sending.
//! - Dedicated cross-process + in-process lock (`work/.vcue_remarks.lock`) loses ZERO remarks under heavy concurrent
//!   `add_remark_with_options`, `update_remark_lico_delivery`, and `reply_remark` bursts.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
use vcue_core::{
    add_remark, add_remark_with_options, load_remarks, prepare_remark_for_lico_retry,
    reconcile_stale_sending_remarks, reply_remark, send_remark_to_lico_and_store_reply,
    set_remarks_lico_session, spawn_lico_remark_send, update_remark_lico_delivery,
    workspace_lico_request_id,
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

fn extract_flag(args_log: &Path, flag: &str) -> String {
    let txt = fs::read_to_string(args_log).expect("read args_log");
    let lines: Vec<&str> = txt.lines().collect();
    for w in lines.windows(2) {
        if w[0] == flag {
            return w[1].to_string();
        }
    }
    panic!("{flag} not found in:\n{txt}");
}

#[test]
fn r50_realistic_lico_exit_codes_delivered_interrupted_and_retry_rules() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _env = EnvRestore::capture(&["VCUE_LICO_BIN", "LICO_SOCKET", "XDG_RUNTIME_DIR"]);

    let ws = temp_ws("exit_codes");
    let args_log = ws.join("args.log");
    let mock = ws.join("mock_lico.sh");

    // 1. Exit 0 + realistic completed JSON + stderr "request id ..." -> replied
    write_exec(
        &mock,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat >/dev/null\n\
             echo 'request id vcue_mock_rem_0001' >&2\n\
             printf '{{\"ok\":1,\"session\":\"s1111111111111111\",\"request_id\":\"vcue_mock_rem_0001\",\"status\":\"completed\",\"answer\":\"Fixed shot 1\",\"notes\":[],\"seq\":10}}\\n'\n\
             exit 0\n",
            args_log.display()
        ),
    );
    env::set_var("VCUE_LICO_BIN", &mock);
    let r1 = add_remark(&ws, "Remark 1", RemarkContext::default()).expect("add r1");
    let ans = send_remark_to_lico_and_store_reply(&ws, &r1.id, "Director", 600).expect("exit 0 ok");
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
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat >/dev/null\n\
             printf 'usage: lico [--socket PATH] <command>\\ngui\\nhelp\\n' >&2\nexit 1\n",
            args_log.display()
        ),
    );
    let r2 = add_remark(&ws, "Remark 2", RemarkContext::default()).expect("add r2");
    assert!(send_remark_to_lico_and_store_reply(&ws, &r2.id, "Director", 600).is_err());
    let rid2_a = extract_flag(&args_log, "--request-id");
    let s2 = load_remarks(&ws).expect("load");
    assert_eq!(s2.remarks[1].lico_status.as_deref(), Some("delivery_failed"));
    assert_eq!(s2.remarks[1].lico_delivery_uncertain, Some(false));
    let err2 = s2.remarks[1].lico_error.as_deref().expect("lico_error");
    assert!(
        err2.contains("LICO_SOCKET") && !err2.contains('\n') && !err2.contains("usage: lico"),
        "expected 1-line missing env error, got: {err2}"
    );

    // 3. Exit 2 PRE-DELIVERY with stderr "request id ..." + stdout {"ok":0,"error":"session_disconnected"} (NO status):
    //    -> MUST be delivery_failed, uncertain=false, reason == "session_disconnected" (NEVER "request id ..."),
    //    and retry increments _r1!
    write_exec(
        &mock,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat >/dev/null\n\
             echo 'request id vcue_a21d4c213d_rem_0002' >&2\n\
             printf '{{\"ok\":0,\"error\":\"session_disconnected\"}}\\n'\n\
             exit 2\n",
            args_log.display()
        ),
    );
    assert!(send_remark_to_lico_and_store_reply(&ws, &r2.id, "Director", 600).is_err());
    let rid2_b = extract_flag(&args_log, "--request-id");
    assert_ne!(rid2_b, rid2_a, "retry after confirmed rejection must increment request_id");
    assert!(rid2_b.ends_with("_r1"), "expected _r1 suffix, got {rid2_b}");
    let s2b = load_remarks(&ws).expect("load");
    assert_eq!(s2b.remarks[1].lico_status.as_deref(), Some("delivery_failed"));
    assert_eq!(s2b.remarks[1].lico_delivery_uncertain, Some(false));
    let err2b = s2b.remarks[1].lico_error.as_deref().unwrap_or("");
    assert_eq!(
        err2b, "session_disconnected",
        "must skip 'request id ...' stderr echo and surface clean JSON error, got: {err2b}"
    );

    // 4. Exit 2 POST-DELIVERY (`answered()`): stderr "request id ..." + stdout with status:"stopped" / "failed"!
    //    -> MUST be "delivered_interrupted" (NOT delivery_failed!), uncertain=true, prepare_remark_for_lico_retry refuses duplicate!
    write_exec(
        &mock,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat >/dev/null\n\
             echo 'request id vcue_a21d4c213d_rem_0003' >&2\n\
             printf '{{\"ok\":0,\"session\":\"s1111111111111111\",\"request_id\":\"vcue_a21d4c213d_rem_0003\",\"status\":\"stopped\",\"answer\":\"\",\"notes\":[\"[turn stopped]\"],\"seq\":14}}\\n'\n\
             exit 2\n",
            args_log.display()
        ),
    );
    let r3 = add_remark(&ws, "Remark 3 stopped turn", RemarkContext::default()).expect("add r3");
    assert!(send_remark_to_lico_and_store_reply(&ws, &r3.id, "Director", 600).is_err());
    let rid3_a = extract_flag(&args_log, "--request-id");
    let s3 = load_remarks(&ws).expect("load");
    assert_eq!(
        s3.remarks[2].lico_status.as_deref(),
        Some("delivered_interrupted"),
        "post-delivery exit 2 with status=stopped must NOT be delivery_failed"
    );
    assert_eq!(s3.remarks[2].lico_delivery_uncertain, Some(true));
    let err3 = s3.remarks[2].lico_error.as_deref().unwrap_or("");
    assert!(
        !err3.contains("request id") && err3.contains("stopped"),
        "expected clean turn-stopped reason, got: {err3}"
    );
    // prepare_remark_for_lico_retry MUST refuse to resend an already-delivered interrupted remark!
    assert_eq!(
        prepare_remark_for_lico_retry(&ws, &r3.id, Some("Director")).expect("retry check"),
        None,
        "already-delivered interrupted remark must NOT be retried as a duplicate"
    );
    // Even if core send is called directly, it MUST reuse the exact same request_id (never _r1)!
    let _ = send_remark_to_lico_and_store_reply(&ws, &r3.id, "Director", 600);
    assert_eq!(
        extract_flag(&args_log, "--request-id"),
        rid3_a,
        "delivered_interrupted must NEVER allocate _r1"
    );
    // Late reply via CLI `reply_remark` transitions delivered_interrupted -> replied!
    let rep3 = reply_remark(&ws, &r3.id, "Handled after turn stop", RemarkStatus::Done).expect("rep3");
    assert_eq!(rep3.lico_status.as_deref(), Some("replied"));
    assert_eq!(rep3.lico_error, None);

    // 5. Exit 3 (cannot reach host) -> delivery_failed, uncertain=false -> retry increments _r1 and succeeds!
    write_exec(
        &mock,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat >/dev/null\necho 'cannot reach the host: os error 2' >&2\nexit 3\n",
            args_log.display()
        ),
    );
    let r4 = add_remark(&ws, "Remark 4 offline", RemarkContext::default()).expect("add r4");
    assert!(send_remark_to_lico_and_store_reply(&ws, &r4.id, "Director", 600).is_err());
    let rid4_a = extract_flag(&args_log, "--request-id");
    write_exec(
        &mock,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat >/dev/null\n\
             echo 'request id ok' >&2\n\
             printf '{{\"ok\":1,\"session\":\"s1\",\"request_id\":\"ok\",\"status\":\"completed\",\"answer\":\"Delivered on retry\",\"notes\":[],\"seq\":20}}\\n'\n\
             exit 0\n",
            args_log.display()
        ),
    );
    let ans4 = send_remark_to_lico_and_store_reply(&ws, &r4.id, "Director", 600).expect("retry ok");
    assert_eq!(ans4, "Delivered on retry");
    let rid4_b = extract_flag(&args_log, "--request-id");
    assert_ne!(rid4_b, rid4_a);
    assert!(rid4_b.ends_with("_r1"));

    // 6. Exit 4 / timeout via `spawn_lico_remark_send` -> passes `--timeout 600`, marks delivered_waiting,
    //    and late reply via `reply_remark` transitions to replied!
    write_exec(
        &mock,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat >/dev/null\n\
             echo 'request id timeout_case' >&2\n\
             printf '{{\"ok\":0,\"error\":\"timeout\",\"session\":\"s1\",\"request_id\":\"timeout_case\",\"status\":\"timeout\",\"answer\":\"\",\"notes\":[],\"seq\":22}}\\n'\n\
             exit 4\n",
            args_log.display()
        ),
    );
    let r5 = add_remark(&ws, "Remark 5 long turn", RemarkContext::default()).expect("add r5");
    spawn_lico_remark_send(ws.clone(), r5.id.clone(), "Director".to_string());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let cur = load_remarks(&ws).expect("load");
        if cur.remarks[4].lico_status.as_deref() == Some("delivered_waiting") {
            break;
        }
        assert!(Instant::now() < deadline, "timed out waiting for delivered_waiting");
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        extract_flag(&args_log, "--timeout"),
        "600",
        "background send must pass --timeout 600"
    );
    let rep5 = reply_remark(&ws, &r5.id, "Late CLI reply", RemarkStatus::Done).expect("reply");
    assert_eq!(rep5.lico_status.as_deref(), Some("replied"));
    assert_eq!(rep5.lico_error, None);

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r50_workspace_request_ids_differ_and_reconcile_never_autosends() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _env = EnvRestore::capture(&["VCUE_LICO_BIN"]);

    let ws_a = temp_ws("ws_a");
    let ws_b = temp_ws("ws_b_copy");

    let id_a = workspace_lico_request_id(&ws_a, "rem_0001", 0);
    let id_b = workspace_lico_request_id(&ws_b, "rem_0001", 0);
    assert_ne!(id_a, id_b, "two workspaces must never share --request-id");
    assert!(id_a.contains("rem_0001") && id_b.contains("rem_0001"));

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

#[test]
fn r50_remarks_lock_loses_zero_remarks_under_concurrent_burst_and_delivery_updates() {
    let ws = temp_ws("concurrent_burst");
    set_remarks_lico_session(&ws, Some("Director")).expect("set sess");

    // 25 remarks added rapidly while background delivery updates AND CLI replies run concurrently!
    let mut handles = Vec::new();
    for i in 1..=25u32 {
        let (entry, _) = add_remark_with_options(
            &ws,
            &format!("burst {i:02}"),
            RemarkContext::default(),
            None,
            None,
            None,
            true,
            true,
        )
        .expect("add burst remark");
        let ws_bg = ws.clone();
        let rid = entry.id.clone();
        handles.push(thread::spawn(move || {
            thread::sleep(Duration::from_millis(((i % 4) * 5) as u64));
            if i % 3 == 0 {
                let _ = reply_remark(&ws_bg, &rid, &format!("CLI reply {i:02}"), RemarkStatus::Done);
            } else {
                let _ = update_remark_lico_delivery(
                    &ws_bg,
                    &rid,
                    Some("Director"),
                    "replied",
                    Some(None),
                    None,
                    None,
                    Some(None),
                    Some(&format!("Lico reply {i:02}")),
                );
            }
        }));
    }
    for h in handles {
        h.join().expect("join writer");
    }

    let final_store = load_remarks(&ws).expect("load final");
    assert_eq!(
        final_store.remarks.len(),
        25,
        "ZERO remarks may be lost under concurrent add + delivery update + reply burst! got {}",
        final_store.remarks.len()
    );
    for i in 1..=25u32 {
        let needle = format!("burst {i:02}");
        let r = final_store
            .remarks
            .iter()
            .find(|r| r.text == needle)
            .unwrap_or_else(|| panic!("missing remark '{needle}'!"));
        assert_eq!(r.lico_status.as_deref(), Some("replied"));
        assert!(r.reply.is_some());
    }

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r50_mid_turn_agent_reply_is_never_clobbered_by_send_thread_and_broken_pipe_reports_real_error() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _env = EnvRestore::capture(&["VCUE_LICO_BIN", "LICO_SOCKET", "XDG_RUNTIME_DIR"]);

    let ws = temp_ws("mid_turn_reply");
    set_remarks_lico_session(&ws, Some("Director")).expect("set sess");
    let mock = ws.join("mock_slow_turn.sh");

    // Verify ALL 5 turn endings (completed, waiting/empty, timeout exit 4, failed exit 2, stopped exit 2):
    // when the agent writes a reply via `reply_remark` mid-turn, the send thread finishing later
    // MUST preserve `reply`, `replied_at`, and `lico_status == "replied"`!
    let cases: [(&str, &str, i32); 5] = [
        (
            "completed",
            r#"{"ok":1,"session":"s1","request_id":"r","status":"completed","answer":"Generic wrap-up text","notes":[],"seq":10}"#,
            0,
        ),
        (
            "waiting",
            r#"{"ok":1,"session":"s1","request_id":"r","status":"waiting","answer":"","notes":[],"seq":11}"#,
            0,
        ),
        (
            "timeout",
            r#"{"ok":0,"error":"timeout","session":"s1","request_id":"r","status":"timeout","answer":"","notes":[],"seq":12}"#,
            4,
        ),
        (
            "failed",
            r#"{"ok":0,"session":"s1","request_id":"r","status":"failed","answer":"","notes":["[turn failed]"],"seq":13}"#,
            2,
        ),
        (
            "stopped",
            r#"{"ok":0,"session":"s1","request_id":"r","status":"stopped","answer":"","notes":["[turn stopped]"],"seq":14}"#,
            2,
        ),
    ];

    env::set_var("VCUE_LICO_BIN", &mock);
    for (case_name, stdout_json, exit_code) in cases {
        let ready = ws.join(format!("ready_{case_name}"));
        let release = ws.join(format!("release_{case_name}"));
        write_exec(
            &mock,
            &format!(
                "#!/bin/sh\ncat >/dev/null\necho 'request id mid_{case_name}' >&2\ntouch '{}'\n\
                 while [ ! -f '{}' ]; do sleep 0.02; done\nprintf '%s\\n' '{}'\nexit {exit_code}\n",
                ready.display(),
                release.display(),
                stdout_json
            ),
        );
        let (entry, _) = add_remark_with_options(
            &ws,
            &format!("Mid-turn reply test: {case_name}"),
            RemarkContext::default(),
            None,
            None,
            None,
            true,
            true,
        )
        .expect("add");
        let ws_bg = ws.clone();
        let rid = entry.id.clone();
        let h = thread::spawn(move || {
            let _ = send_remark_to_lico_and_store_reply(&ws_bg, &rid, "Director", 600);
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready.exists() {
            assert!(Instant::now() < deadline, "mock did not start for {case_name}");
            thread::sleep(Duration::from_millis(10));
        }
        let written = reply_remark(
            &ws,
            &entry.id,
            "WRITTEN BY THE AGENT",
            RemarkStatus::Done,
        )
        .expect("agent reply");
        let expected_replied_at = written.replied_at.clone();
        fs::write(&release, "go").expect("release mock");
        h.join().expect("join send thread");

        let st = load_remarks(&ws).expect("load");
        let final_entry = st
            .remarks
            .iter()
            .find(|r| r.id == entry.id)
            .expect("find entry");
        assert_eq!(
            final_entry.reply.as_deref(),
            Some("WRITTEN BY THE AGENT"),
            "case {case_name}: send thread clobbered agent reply!"
        );
        assert_eq!(
            final_entry.replied_at, expected_replied_at,
            "case {case_name}: send thread modified replied_at!"
        );
        assert_eq!(
            final_entry.lico_status.as_deref(),
            Some("replied"),
            "case {case_name}: send thread reverted lico_status from replied!"
        );
        assert_eq!(
            final_entry.lico_error, None,
            "case {case_name}: send thread set lico_error on replied remark!"
        );
    }

    // P3: If `lico` exits immediately without reading stdin (causing BrokenPipe on a large payload),
    // VCUE must still read exit code & stderr/stdout and report the real error, NOT "Broken pipe"!
    write_exec(
        &mock,
        "#!/bin/sh\necho 'cannot reach the host: os error 2' >&2\nexit 3\n",
    );
    let big_text = "x".repeat(140_000);
    let r_pipe = add_remark(&ws, &big_text, RemarkContext::default()).expect("add big");
    assert!(send_remark_to_lico_and_store_reply(&ws, &r_pipe.id, "Director", 600).is_err());
    let st_pipe = load_remarks(&ws).expect("load pipe");
    let ent_pipe = st_pipe
        .remarks
        .iter()
        .find(|r| r.id == r_pipe.id)
        .expect("find pipe");
    assert_eq!(ent_pipe.lico_status.as_deref(), Some("delivery_failed"));
    assert_eq!(ent_pipe.lico_delivery_uncertain, Some(false));
    let pipe_err = ent_pipe.lico_error.as_deref().unwrap_or("");
    assert!(
        pipe_err.contains("cannot reach Lico host") && !pipe_err.to_ascii_lowercase().contains("broken pipe"),
        "expected real host error instead of Broken pipe, got: {pipe_err}"
    );

    let _ = fs::remove_dir_all(&ws);
}
