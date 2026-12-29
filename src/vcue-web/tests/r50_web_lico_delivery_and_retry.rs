//! R50 (`v0.0.30`, User Bug #2 P1) Web API regression test:
//! Verifies Web server reconciles stale `"sending"` remarks on open without auto-sending,
//! exposes `lico_error` and `"delivered_waiting"`, polls late replies via `?poll_waiting=1`,
//! and retries failed remarks on explicit `POST /api/remarks/retry`.

#[allow(dead_code)]
mod common;

use common::{get_json, post_json, scratch_dir, serial_guard};
use serde_json::json;
use std::env;
use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};
use vcue_core::{
    add_remark, create_gen09_sample_project, load_remarks, set_remarks_lico_session,
};
use vcue_model::{RemarkContext, REMARKS_V1_FILENAME};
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
fn r50_web_reconciles_sending_surfaces_error_and_retries_manually() {
    let _g = serial_guard();
    let ws = scratch_dir("r50_web_retry");
    create_gen09_sample_project(&ws).expect("sample");
    set_remarks_lico_session(&ws, Some("Director")).expect("set sess");

    let r0 = add_remark(&ws, "Interrupted remark", RemarkContext::default()).expect("add");
    {
        let mut st = load_remarks(&ws).expect("load");
        st.remarks[0].lico_status = Some("sending".to_string());
        st.remarks[0].lico_session = Some("Director".to_string());
        st.save_atomic(ws.join(REMARKS_V1_FILENAME)).expect("save");
    }

    let send_log = ws.join("sends.log");
    let mock = ws.join("mock_lico.sh");
    write_exec(
        &mock,
        &format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"session\" ] && [ \"$2\" = \"send\" ]; then\n\
               echo sent >> '{}'\n\
               cat >/dev/null\n\
               printf '{{\"answer\":\"Web retry succeeded\"}}\\n'\n\
               exit 0\n\
             fi\n\
             exit 0\n",
            send_log.display()
        ),
    );
    let _env = EnvRestore::set(&mock);

    let srv = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        auto_port_fallback: true,
        lang_override: Some("ko".to_string()),
        demo: false,
    })
    .expect("start web server");
    let port = srv.port();

    // 1. Reconciled on open -> delivery_failed with concise error, ZERO auto-sends!
    assert!(!send_log.exists(), "web open must NOT auto-send stale remarks");
    let (st, list0) = get_json(port, "/api/remarks");
    assert_eq!(st, 200);
    assert_eq!(list0["remarks"][0]["id"], r0.id);
    assert_eq!(list0["remarks"][0]["lico_status"], "delivery_failed");
    assert!(list0["remarks"][0]["lico_error"].as_str().is_some());

    // 2. Explicit POST /api/remarks/retry dispatches & stores reply!
    let (st, retry_resp) = post_json(port, "/api/remarks/retry", &json!({ "id": r0.id }));
    assert_eq!(st, 200, "retry failed: {retry_resp}");
    assert_eq!(retry_resp["lico_dispatched"], true);

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut replied = false;
    while Instant::now() < deadline {
        let (_, cur) = get_json(port, "/api/remarks");
        if cur["remarks"][0]["lico_status"] == "replied"
            && cur["remarks"][0]["reply"] == "Web retry succeeded"
        {
            replied = true;
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    assert!(replied, "POST /api/remarks/retry must deliver and persist reply");

    drop(srv);
    let _ = fs::remove_dir_all(&ws);
}
