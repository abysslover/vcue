//! R49 (`v0.0.28`, User Bug #1 P1) Web API regression test:
//! Verifies `POST /api/remarks/lico-session` strips leading `@`, rejects nonexistent sessions
//! (HTTP 400 without overwriting), and saves with `verification: "unverified"` when Lico is
//! offline (exit 3).

#[allow(dead_code)]
mod common;

use common::{post_json, scratch_dir, serial_guard};
use serde_json::json;
use std::env;
use std::fs;
use std::path::Path;
use vcue_core::{create_gen09_sample_project, get_remarks_lico_session};
use vcue_web::{start_web_server, WebServerConfig};

struct EnvRestore {
    prev: Option<String>,
}

impl EnvRestore {
    fn set(val: &Path) -> Self {
        let prev = env::var("VCUE_LICO_BIN").ok();
        env::set_var("VCUE_LICO_BIN", val);
        Self { prev }
    }
}

impl Drop for EnvRestore {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => env::set_var("VCUE_LICO_BIN", v),
            None => env::remove_var("VCUE_LICO_BIN"),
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
fn r49_web_lico_session_strips_at_rejects_not_found_and_allows_offline() {
    let _g = serial_guard();
    let ws = scratch_dir("r49_web_lico");
    create_gen09_sample_project(&ws).expect("sample");

    let mock_ok = ws.join("lico_ok.sh");
    write_exec(
        &mock_ok,
        "#!/bin/sh\ncase \"$3\" in @*) echo 'no session' >&2; exit 2 ;; esac\necho '{\"id\":\"s1\"}'\nexit 0\n",
    );
    let _env = EnvRestore::set(&mock_ok);

    let srv = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        auto_port_fallback: true,
        lang_override: Some("ko".to_string()),
        demo: false,
    })
    .expect("start web server");
    let port = srv.port();

    // 1. Strip '@' + verified Found -> 200
    let (st, body) = post_json(
        port,
        "/api/remarks/lico-session",
        &json!({ "session": "@Pri-Director-Critique" }),
    );
    assert_eq!(st, 200, "body={body}");
    assert_eq!(body["lico_session"], "Pri-Director-Critique");
    assert_eq!(body["verification"], "found");

    // 2. Exit 2 (not found) -> 400, keeps previous session intact
    let mock_nf = ws.join("lico_nf.sh");
    write_exec(&mock_nf, "#!/bin/sh\necho 'session not found' >&2\nexit 2\n");
    env::set_var("VCUE_LICO_BIN", &mock_nf);
    let (st, body) = post_json(
        port,
        "/api/remarks/lico-session",
        &json!({ "session": "Missing-Session" }),
    );
    assert_eq!(st, 400, "not-found must return 400: {body}");
    assert_eq!(
        get_remarks_lico_session(&ws).expect("unchanged").as_deref(),
        Some("Pri-Director-Critique")
    );

    // 3. Exit 3 (offline) -> 200 + verification="unverified" (never blocks saving!)
    let mock_off = ws.join("lico_off.sh");
    write_exec(
        &mock_off,
        "#!/bin/sh\necho 'cannot reach the host' >&2\nexit 3\n",
    );
    env::set_var("VCUE_LICO_BIN", &mock_off);
    let (st, body) = post_json(
        port,
        "/api/remarks/lico-session",
        &json!({ "session": "@Offline-Director" }),
    );
    assert_eq!(st, 200, "offline must not block save: {body}");
    assert_eq!(body["lico_session"], "Offline-Director");
    assert_eq!(body["verification"], "unverified");
    assert!(body["verification_reason"]
        .as_str()
        .unwrap_or("")
        .contains("cannot reach Lico host"));

    drop(srv);
    let _ = fs::remove_dir_all(&ws);
}
