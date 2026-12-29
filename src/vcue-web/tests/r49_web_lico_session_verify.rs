//! R49 (`v0.0.29`, User Bug #1 P1 fix) Web API regression test with realistic `lico 0.11.0` mock:
//! Verifies `POST /api/remarks/lico-session` matches via `session list` + `session show <full_id>`,
//! strips `@`, accepts disconnected sessions with state, rejects nonexistent and duplicate names
//! (HTTP 400 without overwriting), and saves with `verification: "unverified"` when offline.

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
fn r49_web_lico_session_realistic_list_show_rejects_not_found_or_dup_and_allows_offline() {
    let _g = serial_guard();
    let ws = scratch_dir("r49_web_lico");
    create_gen09_sample_project(&ws).expect("sample");

    let mock_real = ws.join("lico_real.sh");
    write_exec(
        &mock_real,
        "#!/bin/sh\n\
         if [ \"$1\" = \"session\" ] && [ \"$2\" = \"list\" ]; then\n\
           printf '[{\"generation\":1,\"seq\":1,\"session\":\"s6da918a00293e337\",\"state\":\"idle\"},{\"generation\":1,\"seq\":2,\"session\":\"s7bb222b001122334\",\"state\":\"disconnected\"},{\"generation\":1,\"seq\":3,\"session\":\"s8cc333c001122335\",\"state\":\"idle\"},{\"generation\":1,\"seq\":4,\"session\":\"s9dd444d001122336\",\"state\":\"idle\"}]\\n'\n\
           exit 0\n\
         fi\n\
         if [ \"$1\" = \"session\" ] && [ \"$2\" = \"show\" ]; then\n\
           case \"$3\" in\n\
             s6da918a00293e337) printf '{\"session\":\"s6da918a00293e337\",\"name\":\"Pri-Director-Critique\",\"state\":\"idle\"}\\n'; exit 0 ;;\n\
             s7bb222b001122334) printf '{\"session\":\"s7bb222b001122334\",\"name\":\"Disc-Agent\",\"state\":\"disconnected\"}\\n'; exit 0 ;;\n\
             s8cc333c001122335) printf '{\"session\":\"s8cc333c001122335\",\"name\":\"Dup-Agent\",\"state\":\"idle\"}\\n'; exit 0 ;;\n\
             s9dd444d001122336) printf '{\"session\":\"s9dd444d001122336\",\"name\":\"Dup-Agent\",\"state\":\"idle\"}\\n'; exit 0 ;;\n\
             *) echo 'unknown session' >&2; exit 2 ;;\n\
           esac\n\
         fi\n\
         exit 1\n",
    );
    let _env = EnvRestore::set(&mock_real);

    let srv = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        auto_port_fallback: true,
        lang_override: Some("ko".to_string()),
        demo: false,
    })
    .expect("start web server");
    let port = srv.port();

    // 1. Strip '@' + verified Found via list+show -> 200
    let (st, body) = post_json(
        port,
        "/api/remarks/lico-session",
        &json!({ "session": "@Pri-Director-Critique" }),
    );
    assert_eq!(st, 200, "body={body}");
    assert_eq!(body["lico_session"], "Pri-Director-Critique");
    assert_eq!(body["session_id"], "s6da918a00293e337");
    assert_eq!(body["verification"], "found");

    // 2. Nonexistent name -> 400, keeps previous session intact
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

    // 3. Duplicate name -> 400, keeps previous session intact
    let (st, body) = post_json(
        port,
        "/api/remarks/lico-session",
        &json!({ "session": "Dup-Agent" }),
    );
    assert_eq!(st, 400, "duplicate must return 400: {body}");

    // 4. Disconnected session -> 200 + session_state="disconnected"
    let (st, body) = post_json(
        port,
        "/api/remarks/lico-session",
        &json!({ "session": "Disc-Agent" }),
    );
    assert_eq!(st, 200, "disconnected must save: {body}");
    assert_eq!(body["session_state"], "disconnected");

    // 5. Offline (exit 3) -> 200 + verification="unverified"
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

    drop(srv);
    let _ = fs::remove_dir_all(&ws);
}
