//! R49 (`v0.0.28`, User Bug #1 P1) regression tests:
//! - Strips leading `@` from Lico session names on save AND on send (including legacy workspaces
//!   that already persisted `"@Pri-Director-Critique"` in `vcue_remarks.json`).
//! - Verifies session existence via `VCUE_LICO_BIN` mock scripts covering all exit codes:
//!   - exit 0 -> `Found` (saves cleanly, sends without `@`)
//!   - exit 2 -> `NotFound` (CLI refuses save and notifies immediately)
//!   - exit 3 (`cannot reach the host`) -> `Unverified` (does NOT block save; distinguishes offline)
//!   - exit 1 + multi-line usage dump with `LICO_SOCKET`/`XDG_RUNTIME_DIR` unset -> `Unverified`
//!     with concise single-line reason mentioning missing socket env (never dumps full usage text)
//!   - exit 1 + multi-line usage dump with env set -> concise single-line reason (never usage dump)

use serde_json::json;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use vcue_core::{
    add_remark, concise_lico_failure_reason, dispatch, get_remarks_lico_session, load_remarks,
    normalize_lico_session_name, send_remark_to_lico_and_store_reply, set_remarks_lico_session,
    verify_lico_session, DispatchOptions, LicoSessionCheck,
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
    // Mock rejects any session name starting with '@' (just like real lico 0.11.0 exit 2).
    write_exec(
        &mock,
        &format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$@\" > '{}'\n\
             if [ \"$1\" = \"session\" ] && [ \"$2\" = \"show\" ]; then\n\
               case \"$3\" in @*) echo \"session not found: $3\" >&2; exit 2 ;; esac\n\
               echo '{{\"id\":\"s1234567\",\"name\":\"Pri-Director-Critique\"}}'\n\
               exit 0\n\
             fi\n\
             if [ \"$1\" = \"session\" ] && [ \"$2\" = \"send\" ]; then\n\
               case \"$3\" in @*) echo \"session not found: $3\" >&2; exit 2 ;; esac\n\
               cat >/dev/null\n\
               printf '{{\"request_id\":\"rem_0001\",\"answer\":\"Received cleanly\"}}\\n'\n\
               exit 0\n\
             fi\n\
             exit 1\n",
            args_log.display()
        ),
    );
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
fn r49_verify_lico_session_distinguishes_found_not_found_offline_and_missing_socket_env() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _env = EnvRestore::capture(&["VCUE_LICO_BIN", "LICO_SOCKET", "XDG_RUNTIME_DIR"]);

    let ws = temp_ws("verify_codes");
    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(ws.clone()),
    };

    // Case A: exit 0 -> Found
    let mock_ok = ws.join("lico_ok.sh");
    write_exec(&mock_ok, "#!/bin/sh\necho '{\"id\":\"s1\"}'\nexit 0\n");
    env::set_var("VCUE_LICO_BIN", &mock_ok);
    assert_eq!(verify_lico_session("@Good-Session"), LicoSessionCheck::Found);
    let out_ok = dispatch("remarks", &json!({ "set_session": "@Good-Session" }), &opts);
    assert!(out_ok.ok, "exit 0 must save: {}", out_ok.human_text);
    assert_eq!(out_ok.data["lico_session"], "Good-Session");
    assert_eq!(out_ok.data["verification"], "found");

    // Case B: exit 2 -> NotFound (must refuse save immediately, keeping previous Good-Session!)
    let mock_nf = ws.join("lico_nf.sh");
    write_exec(
        &mock_nf,
        "#!/bin/sh\necho 'session not found: Missing-One' >&2\nexit 2\n",
    );
    env::set_var("VCUE_LICO_BIN", &mock_nf);
    match verify_lico_session("Missing-One") {
        LicoSessionCheck::NotFound(r) => assert!(r.contains("session not found"), "got {r}"),
        other => panic!("expected NotFound, got {other:?}"),
    }
    let out_nf = dispatch("remarks", &json!({ "set_session": "Missing-One" }), &opts);
    assert!(!out_nf.ok, "exit 2 must refuse saving nonexistent session");
    assert_eq!(
        get_remarks_lico_session(&ws).expect("unchanged").as_deref(),
        Some("Good-Session"),
        "refused NotFound save must not overwrite existing valid session"
    );

    // Case C: exit 3 (host offline) -> Unverified (must NOT block saving!)
    let mock_off = ws.join("lico_off.sh");
    write_exec(
        &mock_off,
        "#!/bin/sh\necho 'cannot reach the host: No such file or directory (os error 2)' >&2\nexit 3\n",
    );
    env::set_var("VCUE_LICO_BIN", &mock_off);
    match verify_lico_session("Offline-Target") {
        LicoSessionCheck::Unverified(r) => {
            assert!(r.contains("cannot reach Lico host"), "got {r}");
        }
        other => panic!("expected Unverified for exit 3, got {other:?}"),
    }
    let out_off = dispatch("remarks", &json!({ "set_session": "@Offline-Target" }), &opts);
    assert!(out_off.ok, "offline Lico must NOT block saving: {}", out_off.human_text);
    assert_eq!(out_off.data["lico_session"], "Offline-Target");
    assert_eq!(out_off.data["verification"], "unverified");
    assert_eq!(
        get_remarks_lico_session(&ws).expect("saved offline").as_deref(),
        Some("Offline-Target")
    );

    // Case D: exit 1 + multi-line usage dump with BOTH LICO_SOCKET and XDG_RUNTIME_DIR unset
    let mock_usage = ws.join("lico_usage.sh");
    write_exec(
        &mock_usage,
        "#!/bin/sh\nprintf 'usage: lico [--socket PATH] <command>\\ngui\\nhelp\\nstatus\\nsession list\\n' >&2\nexit 1\n",
    );
    env::set_var("VCUE_LICO_BIN", &mock_usage);
    env::remove_var("LICO_SOCKET");
    env::remove_var("XDG_RUNTIME_DIR");
    match verify_lico_session("NoEnv-Target") {
        LicoSessionCheck::Unverified(r) => {
            assert!(
                r.contains("LICO_SOCKET") && r.contains("XDG_RUNTIME_DIR"),
                "must identify missing socket env vars, got: {r}"
            );
            assert!(
                !r.contains('\n') && !r.contains("usage: lico"),
                "must NEVER leak multi-line usage dump, got: {r}"
            );
        }
        other => panic!("expected Unverified for exit 1 usage dump, got {other:?}"),
    }
    let out_noenv = dispatch("remarks", &json!({ "set_session": "@NoEnv-Target" }), &opts);
    assert!(out_noenv.ok, "exit 1 missing env must NOT block save");
    assert_eq!(out_noenv.data["verification"], "unverified");

    // Case E: exit 1 + usage dump when XDG_RUNTIME_DIR IS set -> still concise one-line reason
    env::set_var("XDG_RUNTIME_DIR", "/run/user/1000");
    let reason_with_env = concise_lico_failure_reason(
        Some(1),
        "",
        "usage: lico [--socket PATH] <command>\ngui\nhelp\n",
    );
    assert!(
        !reason_with_env.contains('\n') && !reason_with_env.contains("usage: lico"),
        "usage dump must collapse to single line: {reason_with_env}"
    );

    let _ = fs::remove_dir_all(&ws);
}
