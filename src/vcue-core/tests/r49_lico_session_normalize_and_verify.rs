//! R49 (`v0.0.29`, User Bug #1 P1 fix) regression tests with realistic `lico 0.11.0` mock:
//! - `session list` returns ONLY `{generation, seq, session, state}` (NO `name` field).
//! - `session show` accepts ONLY full session IDs and returns exit 2 `unknown session` for
//!   session names or short ID prefixes (matching real `lico 0.11.0`).
//! - Covers all 10 cases:
//!   1. Existing session name (`Pri-Director-Critique`) -> Found
//!   2. `@`-prefixed name (`@Pri-Director-Critique`) -> strips `@`, Found, and send works
//!   3. Full ID (`s6da918a00293e337`) and 7+ char prefix (`s6da918`) -> Found
//!   4. Nonexistent name (list + all shows succeed, 0 match) -> NotFound (refuses save)
//!   5. Duplicate name (2 sessions with same name) -> Ambiguous (refuses save, lists IDs)
//!   6. Disconnected session (`state: "disconnected"`) -> Found with state reported
//!   7. Session closed mid-check (one `show` returns exit 2) -> Unverified (NOT rejected!)
//!   8. `session list` fails (exit 3 offline / exit 1 usage dump without socket env) -> Unverified
//!   9. Single `session show` fails (exit 1 or bad JSON) -> Unverified (NOT rejected!)
//!  10. Overall timeout exceeded -> Unverified within bounded time (NOT rejected!)

use serde_json::json;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use vcue_core::{
    add_remark, concise_lico_failure_reason, dispatch, get_remarks_lico_session, load_remarks,
    normalize_lico_session_name, send_remark_to_lico_and_store_reply, set_remarks_lico_session,
    verify_lico_session, verify_lico_session_with_timeout, DispatchOptions, LicoSessionCheck,
};
use vcue_model::{RemarkContext, REMARKS_V1_FILENAME};

static SEQ: AtomicU64 = AtomicU64::new(1);
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn temp_ws(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let d = base.join(format!("vcue_r49_{tag}_{}_{n}", std::process::id()));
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

/// Realistic `lico 0.11.0` mock:
/// - `session list` emits ONLY `{generation, seq, session, state}` (no `name` field)
/// - `session show` accepts ONLY full IDs (`s6da918a00293e337`, etc.); names/prefixes exit 2
/// - `session send` accepts normalized names (no `@`) and full IDs; `@*` exits 2
fn write_realistic_lico_mock(path: &Path, args_log: &Path) {
    write_exec(
        path,
        &format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$@\" > '{}'\n\
             if [ \"$1\" = \"session\" ] && [ \"$2\" = \"list\" ]; then\n\
               printf '[{{\"generation\":1,\"seq\":1,\"session\":\"s6da918a00293e337\",\"state\":\"idle\"}},{{\"generation\":1,\"seq\":2,\"session\":\"s7bb222b001122334\",\"state\":\"disconnected\"}},{{\"generation\":1,\"seq\":3,\"session\":\"s8cc333c001122335\",\"state\":\"idle\"}},{{\"generation\":1,\"seq\":4,\"session\":\"s9dd444d001122336\",\"state\":\"busy\"}}]\\n'\n\
               exit 0\n\
             fi\n\
             if [ \"$1\" = \"session\" ] && [ \"$2\" = \"show\" ]; then\n\
               case \"$3\" in\n\
                 s6da918a00293e337) printf '{{\"session\":\"s6da918a00293e337\",\"name\":\"Pri-Director-Critique\",\"state\":\"idle\"}}\\n'; exit 0 ;;\n\
                 s7bb222b001122334) printf '{{\"session\":\"s7bb222b001122334\",\"name\":\"Disconnected-Helper\",\"state\":\"disconnected\"}}\\n'; exit 0 ;;\n\
                 s8cc333c001122335) printf '{{\"session\":\"s8cc333c001122335\",\"name\":\"Dup-Agent\",\"state\":\"idle\"}}\\n'; exit 0 ;;\n\
                 s9dd444d001122336) printf '{{\"session\":\"s9dd444d001122336\",\"name\":\"Dup-Agent\",\"state\":\"busy\"}}\\n'; exit 0 ;;\n\
                 *) echo 'unknown session' >&2; exit 2 ;;\n\
               esac\n\
             fi\n\
             if [ \"$1\" = \"session\" ] && [ \"$2\" = \"send\" ]; then\n\
               case \"$3\" in @*) echo 'unknown session' >&2; exit 2 ;; esac\n\
               cat >/dev/null\n\
               printf '{{\"request_id\":\"rem_0001\",\"answer\":\"Received cleanly\"}}\\n'\n\
               exit 0\n\
             fi\n\
             exit 1\n",
            args_log.display()
        ),
    );
}

#[test]
fn r49_strips_leading_at_on_save_read_and_send_including_legacy_json() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _env = EnvRestore::capture(&["VCUE_LICO_BIN"]);

    assert_eq!(
        normalize_lico_session_name("  @@Pri-Director-Critique  ").as_deref(),
        Some("Pri-Director-Critique")
    );
    assert_eq!(normalize_lico_session_name(" @@@ "), None);

    let ws = temp_ws("strip_at");
    let args_log = ws.join("args.log");
    let mock = ws.join("mock_lico.sh");
    write_realistic_lico_mock(&mock, &args_log);
    env::set_var("VCUE_LICO_BIN", &mock);

    // 1. Saving "@Pri-Director-Critique" strips '@' on disk.
    let saved = set_remarks_lico_session(&ws, Some("@Pri-Director-Critique")).expect("set");
    assert_eq!(saved.as_deref(), Some("Pri-Director-Critique"));
    let raw_json = fs::read_to_string(ws.join(REMARKS_V1_FILENAME)).expect("read json");
    assert!(raw_json.contains("\"Pri-Director-Critique\""));
    assert!(!raw_json.contains("\"@Pri-Director-Critique\""));

    // 2. Legacy workspace that ALREADY had "@Pri-Director-Critique" in vcue_remarks.json:
    let patched = raw_json.replace("\"Pri-Director-Critique\"", "\"@Pri-Director-Critique\"");
    fs::write(ws.join(REMARKS_V1_FILENAME), patched).expect("write legacy @");
    assert_eq!(
        get_remarks_lico_session(&ws).expect("get normalized").as_deref(),
        Some("Pri-Director-Critique")
    );

    // 3. Direct send with "@Pri-Director-Critique" ALSO strips '@' before invoking `lico session send`.
    let rem = add_remark(
        &ws,
        "Audio volume check",
        RemarkContext {
            tab: "watch".to_string(),
            ..Default::default()
        },
    )
    .expect("add remark");
    let ans = send_remark_to_lico_and_store_reply(&ws, &rem.id, "@Pri-Director-Critique", 10)
        .expect("send must strip @ and succeed");
    assert_eq!(ans, "Received cleanly");

    let args_sent = fs::read_to_string(&args_log).expect("read args");
    let argv: Vec<&str> = args_sent.lines().collect();
    assert_eq!(argv[0], "session");
    assert_eq!(argv[1], "send");
    assert_eq!(argv[2], "Pri-Director-Critique");

    let store = load_remarks(&ws).expect("reload");
    assert_eq!(
        store.remarks[0].lico_session.as_deref(),
        Some("Pri-Director-Critique")
    );
    assert_eq!(store.remarks[0].lico_status.as_deref(), Some("replied"));

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r49_verify_lico_session_realistic_list_and_show_all_10_cases() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _env = EnvRestore::capture(&["VCUE_LICO_BIN", "LICO_SOCKET", "XDG_RUNTIME_DIR"]);

    let ws = temp_ws("verify_10");
    let args_log = ws.join("args.log");
    let mock = ws.join("lico_real.sh");
    write_realistic_lico_mock(&mock, &args_log);
    env::set_var("VCUE_LICO_BIN", &mock);

    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(ws.clone()),
    };

    // Case 1 & 2: Existing name & @-prefixed name -> Found via list + show!
    assert_eq!(
        verify_lico_session("Pri-Director-Critique"),
        LicoSessionCheck::Found {
            session_id: "s6da918a00293e337".to_string(),
            state: Some("idle".to_string()),
        }
    );
    let out_at = dispatch(
        "remarks",
        &json!({ "set_session": "@Pri-Director-Critique" }),
        &opts,
    );
    assert!(out_at.ok, "@-name must verify Found and save: {}", out_at.human_text);
    assert_eq!(out_at.data["lico_session"], "Pri-Director-Critique");
    assert_eq!(out_at.data["verification"], "found");

    // Case 3: Full ID and 7+ char prefix -> Found!
    assert_eq!(
        verify_lico_session("s6da918a00293e337"),
        LicoSessionCheck::Found {
            session_id: "s6da918a00293e337".to_string(),
            state: Some("idle".to_string()),
        }
    );
    assert_eq!(
        verify_lico_session("s6da918"),
        LicoSessionCheck::Found {
            session_id: "s6da918a00293e337".to_string(),
            state: Some("idle".to_string()),
        }
    );

    // Case 4: Nonexistent name (list + ALL shows succeeded, 0 matched) -> NotFound (refused!)
    match verify_lico_session("No-Such-Session") {
        LicoSessionCheck::NotFound(r) => assert!(r.contains("No-Such-Session"), "got {r}"),
        other => panic!("expected NotFound, got {other:?}"),
    }
    let out_nf = dispatch(
        "remarks",
        &json!({ "set_session": "No-Such-Session" }),
        &opts,
    );
    assert!(!out_nf.ok, "nonexistent session must be refused");
    assert_eq!(
        get_remarks_lico_session(&ws).expect("unchanged").as_deref(),
        Some("Pri-Director-Critique")
    );

    // Case 5: Duplicate name -> Ambiguous (refused with matching IDs!)
    match verify_lico_session("Dup-Agent") {
        LicoSessionCheck::Ambiguous { count, ids, sessions } => {
            assert_eq!(count, 2);
            assert!(ids.contains(&"s8cc333c001122335".to_string()));
            assert!(ids.contains(&"s9dd444d001122336".to_string()));
            assert_eq!(sessions.len(), 2);
        }
        other => panic!("expected Ambiguous, got {other:?}"),
    }
    let out_dup = dispatch("remarks", &json!({ "set_session": "Dup-Agent" }), &opts);
    assert!(!out_dup.ok, "duplicate name must be refused");
    assert!(out_dup.human_text.contains("Multiple Lico sessions"));

    // Case 6: Disconnected session -> Found with state="disconnected" (saves and reports state!)
    assert_eq!(
        verify_lico_session("Disconnected-Helper"),
        LicoSessionCheck::Found {
            session_id: "s7bb222b001122334".to_string(),
            state: Some("disconnected".to_string()),
        }
    );
    let out_disc = dispatch(
        "remarks",
        &json!({ "set_session": "Disconnected-Helper" }),
        &opts,
    );
    assert!(out_disc.ok, "disconnected session must be accepted: {}", out_disc.human_text);
    assert_eq!(out_disc.data["session_state"], "disconnected");
    assert!(out_disc.human_text.contains("disconnected"));

    // Case 7: Session closed mid-check (one `show` returns exit 2) -> Unverified, NEVER NotFound!
    let mock_closed = ws.join("lico_closed_mid.sh");
    write_exec(
        &mock_closed,
        "#!/bin/sh\n\
         if [ \"$1\" = \"session\" ] && [ \"$2\" = \"list\" ]; then\n\
           printf '[{\"generation\":1,\"seq\":1,\"session\":\"s1111111111111111\",\"state\":\"idle\"},{\"generation\":1,\"seq\":2,\"session\":\"s2222222222222222\",\"state\":\"idle\"}]\\n'\n\
           exit 0\n\
         fi\n\
         if [ \"$1\" = \"session\" ] && [ \"$2\" = \"show\" ]; then\n\
           if [ \"$3\" = \"s1111111111111111\" ]; then printf '{\"session\":\"s1111111111111111\",\"name\":\"Other\",\"state\":\"idle\"}\\n'; exit 0; fi\n\
           echo 'unknown session' >&2; exit 2\n\
         fi\n\
         exit 1\n",
    );
    env::set_var("VCUE_LICO_BIN", &mock_closed);
    match verify_lico_session("Target-Closed-Race") {
        LicoSessionCheck::Unverified(r) => {
            assert!(r.contains("closed"), "expected mid-check close reason, got: {r}");
        }
        other => panic!("mid-check exit 2 on show must yield Unverified, got {other:?}"),
    }

    // Case 8: `session list` fails (exit 3 offline & exit 1 usage dump without socket env) -> Unverified
    let mock_off = ws.join("lico_off.sh");
    write_exec(
        &mock_off,
        "#!/bin/sh\necho 'cannot reach the host: os error 2' >&2\nexit 3\n",
    );
    env::set_var("VCUE_LICO_BIN", &mock_off);
    match verify_lico_session("Offline-Target") {
        LicoSessionCheck::Unverified(r) => assert!(r.contains("cannot reach Lico host"), "got {r}"),
        other => panic!("expected Unverified for exit 3, got {other:?}"),
    }
    let out_off = dispatch("remarks", &json!({ "set_session": "@Offline-Target" }), &opts);
    assert!(out_off.ok && out_off.data["verification"] == "unverified");

    let mock_usage = ws.join("lico_usage.sh");
    write_exec(
        &mock_usage,
        "#!/bin/sh\nprintf 'usage: lico [--socket PATH] <command>\\ngui\\nhelp\\nstatus\\n' >&2\nexit 1\n",
    );
    env::set_var("VCUE_LICO_BIN", &mock_usage);
    env::remove_var("LICO_SOCKET");
    env::remove_var("XDG_RUNTIME_DIR");
    match verify_lico_session("NoEnv-Target") {
        LicoSessionCheck::Unverified(r) => {
            assert!(r.contains("LICO_SOCKET") && r.contains("XDG_RUNTIME_DIR"), "got {r}");
            assert!(!r.contains('\n') && !r.contains("usage: lico"), "got {r}");
        }
        other => panic!("expected Unverified for exit 1 usage dump, got {other:?}"),
    }
    env::set_var("XDG_RUNTIME_DIR", "/run/user/1000");
    let r_env = concise_lico_failure_reason(Some(1), "", "usage: lico [--socket PATH]\ngui\n");
    assert!(!r_env.contains('\n') && !r_env.contains("usage: lico"));

    // Case 9: Single `session show` fails (exit 1 or bad JSON) -> Unverified, NEVER NotFound!
    let mock_bad_show = ws.join("lico_bad_show.sh");
    write_exec(
        &mock_bad_show,
        "#!/bin/sh\n\
         if [ \"$1\" = \"session\" ] && [ \"$2\" = \"list\" ]; then\n\
           printf '[{\"generation\":1,\"seq\":1,\"session\":\"s1111111111111111\",\"state\":\"idle\"},{\"generation\":1,\"seq\":2,\"session\":\"s2222222222222222\",\"state\":\"idle\"}]\\n'\n\
           exit 0\n\
         fi\n\
         if [ \"$3\" = \"s1111111111111111\" ]; then printf '{\"session\":\"s1111111111111111\",\"name\":\"Other\"}\\n'; exit 0; fi\n\
         printf 'not-valid-json\\n'\n\
         exit 0\n",
    );
    env::set_var("VCUE_LICO_BIN", &mock_bad_show);
    match verify_lico_session("Some-Name") {
        LicoSessionCheck::Unverified(r) => assert!(r.contains("JSON"), "got {r}"),
        other => panic!("bad JSON on one show must yield Unverified, got {other:?}"),
    }

    // Case 10: Overall timeout exceeded across multiple sessions -> Unverified within budget!
    let mock_slow = ws.join("lico_slow.sh");
    write_exec(
        &mock_slow,
        "#!/bin/sh\n\
         if [ \"$1\" = \"session\" ] && [ \"$2\" = \"list\" ]; then\n\
           printf '[{\"generation\":1,\"seq\":1,\"session\":\"s1111111111111111\",\"state\":\"idle\"},{\"generation\":1,\"seq\":2,\"session\":\"s2222222222222222\",\"state\":\"idle\"}]\\n'\n\
           exit 0\n\
         fi\n\
         sleep 2\n\
         printf '{\"session\":\"s1111111111111111\",\"name\":\"Slow\"}\\n'\n\
         exit 0\n",
    );
    env::set_var("VCUE_LICO_BIN", &mock_slow);
    let t0 = Instant::now();
    match verify_lico_session_with_timeout("Missing-Slow", Duration::from_millis(250)) {
        LicoSessionCheck::Unverified(r) => assert!(r.contains("timed out"), "got {r}"),
        other => panic!("overall timeout must yield Unverified, got {other:?}"),
    }
    assert!(
        t0.elapsed() < Duration::from_millis(900),
        "overall timeout must bound verification promptly, took {:?}",
        t0.elapsed()
    );

    // Case 11 (P3 pipe-buffer drain): >100 KiB JSON from `session show` must NEVER deadlock!
    let mock_big = ws.join("lico_big_100k.sh");
    let big_pad = "x".repeat(110_000);
    let big_json = format!(
        "{{\"session\":\"s6da918a00293e337\",\"name\":\"Big-Payload-Session\",\"state\":\"idle\",\"blob\":\"{big_pad}\"}}"
    );
    let big_json_path = ws.join("big_show.json");
    fs::write(&big_json_path, &big_json).expect("write 110KB json");
    write_exec(
        &mock_big,
        &format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"session\" ] && [ \"$2\" = \"list\" ]; then\n\
               printf '[{{\"generation\":1,\"seq\":1,\"session\":\"s6da918a00293e337\",\"state\":\"idle\"}}]\\n'\n\
               exit 0\n\
             fi\n\
             if [ \"$1\" = \"session\" ] && [ \"$2\" = \"show\" ] && [ \"$3\" = \"s6da918a00293e337\" ]; then\n\
               cat '{}'\n\
               exit 0\n\
             fi\n\
             echo 'unknown session' >&2; exit 2\n",
            big_json_path.display()
        ),
    );
    env::set_var("VCUE_LICO_BIN", &mock_big);
    assert_eq!(
        verify_lico_session("Big-Payload-Session"),
        LicoSessionCheck::Found {
            session_id: "s6da918a00293e337".to_string(),
            state: Some("idle".to_string()),
        },
        ">100 KiB stdout from session show must drain concurrently without pipe deadlock"
    );

    let _ = fs::remove_dir_all(&ws);
}
