//! R49 (`v0.0.28`, User Bug #1 P1) GUI regression test:
//! Verifies desktop GUI `SaveLicoSession` strips leading `@`, rejects exit-2 nonexistent sessions
//! immediately without overwriting, allows saving with explicit "unverified" status when Lico is
//! offline (exit 3) or socket env vars are missing (exit 1 + usage dump), and never dumps full
//! multi-line `lico` usage text into `status_line`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use vcue_core::{create_gen09_sample_project, get_remarks_lico_session};
use vcue_gui::WorkbenchState;
use vcue_gui_primitives::controls::{Action, TextInputTarget};

static SEQ: AtomicU64 = AtomicU64::new(1);
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn temp_ws(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let d = base.join(format!("vcue_r49_gui_{tag}_{}_{n}", std::process::id()));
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
fn r49_gui_save_lico_session_strips_at_notifies_not_found_and_allows_offline_unverified() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _env = EnvRestore::capture(&["VCUE_LICO_BIN", "LICO_SOCKET", "XDG_RUNTIME_DIR"]);
    let ws = temp_ws("session_check");
    create_gen09_sample_project(&ws).expect("sample");

    let mock_ok = ws.join("lico_ok.sh");
    write_exec(
        &mock_ok,
        "#!/bin/sh\ncase \"$3\" in @*) echo 'no session' >&2; exit 2 ;; esac\necho '{\"id\":\"s1\"}'\nexit 0\n",
    );
    env::set_var("VCUE_LICO_BIN", &mock_ok);

    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    s.use_null_audio_backend();

    // 1. Enter "@Pri-Director-Critique" -> strips '@' and saves cleanly!
    s.apply_action(Action::FocusTextInput(TextInputTarget::LicoSessionInput));
    s.apply_action(Action::CommitText("@Pri-Director-Critique".to_string()));
    s.apply_action(Action::SaveLicoSession);
    assert_eq!(
        s.remarks.lico_session.as_deref(),
        Some("Pri-Director-Critique")
    );
    assert_eq!(s.remarks.lico_session_input, "Pri-Director-Critique");
    assert_eq!(
        get_remarks_lico_session(&ws).expect("disk").as_deref(),
        Some("Pri-Director-Critique")
    );
    assert!(s.status_line.contains("Pri-Director-Critique"));

    // 2. Exit 2 (not found) -> notifies immediately and keeps existing valid session!
    let mock_nf = ws.join("lico_nf.sh");
    write_exec(
        &mock_nf,
        "#!/bin/sh\necho 'session not found: Ghost-Agent' >&2\nexit 2\n",
    );
    env::set_var("VCUE_LICO_BIN", &mock_nf);
    s.remarks.lico_session_input = "Ghost-Agent".to_string();
    s.apply_action(Action::SaveLicoSession);
    assert!(
        s.status_line.contains("찾을 수 없습니다") && s.status_line.contains("Ghost-Agent"),
        "expected ko not-found alert, got: {}",
        s.status_line
    );
    assert_eq!(
        s.remarks.lico_session.as_deref(),
        Some("Pri-Director-Critique"),
        "not-found save must keep prior valid session"
    );

    // 3. Exit 3 (offline host) -> saves without blocking and marks "확인 못 함"
    let mock_off = ws.join("lico_off.sh");
    write_exec(
        &mock_off,
        "#!/bin/sh\necho 'cannot reach the host: os error 2' >&2\nexit 3\n",
    );
    env::set_var("VCUE_LICO_BIN", &mock_off);
    s.remarks.lico_session_input = "@Offline-Director".to_string();
    s.apply_action(Action::SaveLicoSession);
    assert_eq!(s.remarks.lico_session.as_deref(), Some("Offline-Director"));
    assert!(
        s.status_line.contains("확인 못 함"),
        "offline save must indicate unverified, got: {}",
        s.status_line
    );

    // 4. Exit 1 + usage dump without socket env -> saves, marks unverified, concise single line
    let mock_usage = ws.join("lico_usage.sh");
    write_exec(
        &mock_usage,
        "#!/bin/sh\nprintf 'usage: lico [--socket PATH] <command>\\nhelp\\nstatus\\n' >&2\nexit 1\n",
    );
    env::set_var("VCUE_LICO_BIN", &mock_usage);
    env::remove_var("LICO_SOCKET");
    env::remove_var("XDG_RUNTIME_DIR");
    s.remarks.lico_session_input = "@NoEnv-Director".to_string();
    s.apply_action(Action::SaveLicoSession);
    assert_eq!(s.remarks.lico_session.as_deref(), Some("NoEnv-Director"));
    assert!(
        s.status_line.contains("확인 못 함")
            && s.status_line.contains("LICO_SOCKET")
            && !s.status_line.contains('\n')
            && !s.status_line.contains("usage: lico"),
        "expected concise single-line env warning, got: {}",
        s.status_line
    );

    let _ = fs::remove_dir_all(&ws);
}
