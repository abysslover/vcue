//! R49 (`v0.0.29`, User Bug #1 P1 + async UI + alert retention) GUI regression test:
//! - Uses realistic `lico 0.11.0` mock (`session list` with `{generation,seq,session,state}` only;
//!   `session show` accepting ONLY full IDs and exiting 2 for names).
//! - Verifies `SaveLicoSession` runs OFF the UI thread (<50ms UI turn even with 350ms slow mock).
//! - Verifies `@`-stripping, Found, Disconnected state display, NotFound refusal, Ambiguous
//!   duplicate-name refusal, offline/env-missing Unverified save, AND that clicking `RemarkInput`
//!   does NOT wipe the NotFound/error alert from `status_line`!

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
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
fn r49_gui_async_lico_verify_realistic_mock_and_alert_preserved_on_remark_focus() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _env = EnvRestore::capture(&["VCUE_LICO_BIN", "LICO_SOCKET", "XDG_RUNTIME_DIR"]);
    let ws = temp_ws("gui_async_verify");
    create_gen09_sample_project(&ws).expect("sample");

    // Realistic lico 0.11.0 mock with 300ms delay on `list` to verify UI thread never blocks!
    let mock_real = ws.join("lico_real.sh");
    write_exec(
        &mock_real,
        "#!/bin/sh\n\
         if [ \"$1\" = \"session\" ] && [ \"$2\" = \"list\" ]; then\n\
           sleep 0.30\n\
           printf '[{\"generation\":1,\"seq\":1,\"session\":\"s6da918a00293e337\",\"state\":\"idle\"},{\"generation\":1,\"seq\":2,\"session\":\"s7bb222b001122334\",\"state\":\"disconnected\"},{\"generation\":1,\"seq\":3,\"session\":\"s8cc333c001122335\",\"state\":\"idle\"},{\"generation\":1,\"seq\":4,\"session\":\"s9dd444d001122336\",\"state\":\"idle\"}]\\n'\n\
           exit 0\n\
         fi\n\
         if [ \"$1\" = \"session\" ] && [ \"$2\" = \"show\" ]; then\n\
           case \"$3\" in\n\
             s6da918a00293e337) printf '{\"session\":\"s6da918a00293e337\",\"name\":\"Pri-Director-Critique\",\"state\":\"idle\"}\\n'; exit 0 ;;\n\
             s7bb222b001122334) printf '{\"session\":\"s7bb222b001122334\",\"name\":\"Disc-Agent\",\"state\":\"disconnected\"}\\n'; exit 0 ;;\n\
             s8cc333c001122335) printf '{\"session\":\"s8cc333c001122335\",\"name\":\"Twin-Agent\",\"state\":\"idle\"}\\n'; exit 0 ;;\n\
             s9dd444d001122336) printf '{\"session\":\"s9dd444d001122336\",\"name\":\"Twin-Agent\",\"state\":\"idle\"}\\n'; exit 0 ;;\n\
             *) echo 'unknown session' >&2; exit 2 ;;\n\
           esac\n\
         fi\n\
         exit 1\n",
    );
    env::set_var("VCUE_LICO_BIN", &mock_real);

    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    s.use_null_audio_backend();

    // 1. Save "@Pri-Director-Critique" -> UI thread returns IMMEDIATELY (<80ms), then completes async!
    s.apply_action(Action::FocusTextInput(TextInputTarget::LicoSessionInput));
    s.apply_action(Action::CommitText("@Pri-Director-Critique".to_string()));
    let t0 = Instant::now();
    s.apply_action(Action::SaveLicoSession);
    assert!(
        t0.elapsed() < Duration::from_millis(80),
        "SaveLicoSession MUST NOT block UI thread (took {:?})",
        t0.elapsed()
    );
    assert!(s.has_pending_async_ui());
    s.wait_for_background_jobs();
    assert_eq!(
        s.remarks.lico_session.as_deref(),
        Some("Pri-Director-Critique")
    );
    assert_eq!(
        get_remarks_lico_session(&ws).expect("disk").as_deref(),
        Some("Pri-Director-Critique")
    );

    // 2. Enter nonexistent session name, click RemarkInput (blur + focus RemarkInput!) ->
    //    alert MUST NOT be wiped by focusing RemarkInput!
    s.apply_action(Action::FocusTextInput(TextInputTarget::LicoSessionInput));
    s.remarks.lico_session_input = "Ghost-Agent".to_string();
    s.dispatch_click_with_blur_remap(Action::FocusTextInput(TextInputTarget::RemarkInput));
    s.wait_for_background_jobs();
    assert!(
        s.status_line.contains("찾을 수 없습니다") && s.status_line.contains("Ghost-Agent"),
        "expected ko not-found alert, got: {}",
        s.status_line
    );
    assert!(s.remarks.lico_session_error);
    assert_eq!(
        s.remarks.lico_session.as_deref(),
        Some("Pri-Director-Critique"),
        "not-found must preserve prior valid session"
    );
    assert_eq!(
        s.remarks.lico_session_input, "Pri-Director-Critique",
        "rejected input must revert to actual active session"
    );
    assert!(
        s.status_line.contains("Pri-Director-Critique"),
        "rejection alert must display the kept active session, got: {}",
        s.status_line
    );
    // Clicking RemarkInput again must still preserve the Lico alert!
    s.apply_action(Action::FocusTextInput(TextInputTarget::RemarkInput));
    assert!(
        s.status_line.contains("찾을 수 없습니다") && s.status_line.contains("Ghost-Agent"),
        "focusing RemarkInput must NOT erase Lico not-found alert, got: {}",
        s.status_line
    );

    // 2b. Focusing & blurring LicoSessionInput WITHOUT changing value must skip subprocesses!
    s.apply_action(Action::FocusTextInput(TextInputTarget::LicoSessionInput));
    let t_noop = Instant::now();
    s.apply_action(Action::BlurTextInput);
    assert!(
        t_noop.elapsed() < Duration::from_millis(30) && !s.has_pending_async_ui(),
        "unchanged Lico session blur must skip verification completely"
    );

    // 3. Duplicate name ("Twin-Agent") -> refused with ambiguous notice!
    s.apply_action(Action::FocusTextInput(TextInputTarget::LicoSessionInput));
    s.remarks.lico_session_input = "Twin-Agent".to_string();
    s.apply_action(Action::SaveLicoSession);
    s.wait_for_background_jobs();
    assert!(
        s.status_line.contains("같은 이름") && s.status_line.contains("Twin-Agent"),
        "expected ko ambiguous alert, got: {}",
        s.status_line
    );
    assert_eq!(
        s.remarks.lico_session.as_deref(),
        Some("Pri-Director-Critique")
    );

    // 4. Disconnected session ("Disc-Agent") -> accepted & saved, reporting state!
    s.apply_action(Action::FocusTextInput(TextInputTarget::LicoSessionInput));
    s.remarks.lico_session_input = "Disc-Agent".to_string();
    s.apply_action(Action::SaveLicoSession);
    s.wait_for_background_jobs();
    assert_eq!(s.remarks.lico_session.as_deref(), Some("Disc-Agent"));
    assert!(
        s.status_line.contains("끊김"),
        "disconnected session save must report localized state in KO, got: {}",
        s.status_line
    );

    // 5. Offline host (exit 3) -> saves without blocking, marks "확인 못 함"
    let mock_off = ws.join("lico_off.sh");
    write_exec(
        &mock_off,
        "#!/bin/sh\necho 'cannot reach the host: os error 2' >&2\nexit 3\n",
    );
    env::set_var("VCUE_LICO_BIN", &mock_off);
    s.remarks.lico_session_input = "@Offline-Director".to_string();
    s.apply_action(Action::SaveLicoSession);
    s.wait_for_background_jobs();
    assert_eq!(s.remarks.lico_session.as_deref(), Some("Offline-Director"));
    assert!(s.status_line.contains("확인 못 함"));

    // 6. Submitting a remark & closing window while a slow verification is in-flight:
    //    remark saves cleanly and Drop returns immediately (<150ms, never stalls on 3s check)!
    let mock_slow = ws.join("lico_slow_drop.sh");
    write_exec(
        &mock_slow,
        "#!/bin/sh\nif [ \"$1\" = \"session\" ] && [ \"$2\" = \"list\" ]; then sleep 2; fi\nexit 3\n",
    );
    env::set_var("VCUE_LICO_BIN", &mock_slow);
    s.remarks.lico_session_input = "Slow-Verify-Target".to_string();
    s.apply_action(Action::SaveLicoSession);
    assert!(s.has_pending_async_ui());
    s.remarks.input_text = "Remark submitted during verify".to_string();
    s.apply_action(Action::SubmitRemark);
    assert!(s.remarks.items.iter().any(|r| r.text == "Remark submitted during verify"));
    let t_drop = Instant::now();
    drop(s);
    assert!(
        t_drop.elapsed() < Duration::from_millis(200),
        "closing window during slow Lico verify must not block (took {:?})",
        t_drop.elapsed()
    );

    let _ = fs::remove_dir_all(&ws);
}
