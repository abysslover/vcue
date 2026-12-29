//! R50 (`v0.0.30`, User Bug #2 P1 + 0.0.29 P2 verification races) GUI regression tests:
//! 1. Startup reconciles stale `"sending"` remarks without auto-sending, and `Action::RetryRemarkLico`
//!    manually retries failed remarks using the configured session and persists the reply.
//! 2. All 3 async verification P2 races with delayed `session show` mock:
//!    - Switching workspace A -> B during in-flight check NEVER saves A's name into B!
//!    - Reverting `Good -> New (checking...) -> Good` cancels `New` so final session stays `Good`!
//!    - Typing `Oth` into `LicoSessionInput` while `New` check finishes NEVER overwrites user input!

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
use vcue_core::{
    add_remark, create_gen09_sample_project, get_remarks_lico_session, load_remarks,
    set_remarks_lico_session,
};
use vcue_gui::WorkbenchState;
use vcue_gui_primitives::controls::{Action, TextInputTarget};
use vcue_model::{RemarkContext, REMARKS_V1_FILENAME};

static SEQ: AtomicU64 = AtomicU64::new(1);
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn temp_ws(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let d = base.join(format!("vcue_r50_gui_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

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
fn r50_gui_reconciles_stale_sending_and_manual_retry_succeeds() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ws = temp_ws("gui_retry");
    create_gen09_sample_project(&ws).expect("sample");
    set_remarks_lico_session(&ws, Some("Pri-Director-Critique")).expect("set sess");

    let r0 = add_remark(&ws, "Stuck from earlier crash", RemarkContext::default()).expect("add");
    {
        let mut st = load_remarks(&ws).expect("load");
        st.remarks[0].lico_status = Some("sending".to_string());
        st.remarks[0].lico_session = Some("Pri-Director-Critique".to_string());
        st.save_atomic(ws.join(REMARKS_V1_FILENAME)).expect("save");
    }

    let send_count_file = ws.join("send_count.txt");
    let mock = ws.join("mock_lico.sh");
    write_exec(
        &mock,
        &format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"session\" ] && [ \"$2\" = \"send\" ]; then\n\
               echo x >> '{}'\n\
               cat >/dev/null\n\
               printf '{{\"answer\":\"Fixed after retry\"}}\\n'\n\
               exit 0\n\
             fi\n\
             exit 0\n",
            send_count_file.display()
        ),
    );
    let _env = EnvRestore::set(&mock);

    // Opening workspace reconciles stale "sending" -> "delivery_failed" WITHOUT auto-sending!
    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    s.use_null_audio_backend();
    assert!(!send_count_file.exists(), "open must NEVER auto-send stale remarks");
    assert_eq!(s.remarks.items[0].id, r0.id);
    assert_eq!(
        s.remarks.items[0].lico_status.as_deref(),
        Some("delivery_failed")
    );
    assert!(s.remarks.items[0].lico_error.is_some());

    // Manual Retry button (`Action::RetryRemarkLico(0)`) dispatches and stores reply!
    s.apply_action(Action::RetryRemarkLico(0));
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut replied = false;
    while Instant::now() < deadline {
        s.refresh_remarks_from_disk();
        if s.remarks.items[0].lico_status.as_deref() == Some("replied") {
            replied = true;
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    assert!(replied, "manual RetryRemarkLico must deliver and store reply");
    assert_eq!(
        s.remarks.items[0].reply.as_deref(),
        Some("Fixed after retry")
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r50_gui_async_verify_p2_races_workspace_switch_revert_and_live_typing() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ws_a = temp_ws("race_a");
    let ws_b = temp_ws("race_b");
    create_gen09_sample_project(&ws_a).expect("sample a");
    create_gen09_sample_project(&ws_b).expect("sample b");
    set_remarks_lico_session(&ws_a, Some("Good")).expect("set a");
    set_remarks_lico_session(&ws_b, Some("Second")).expect("set b");

    let mock_slow = ws_a.join("mock_slow_show.sh");
    write_exec(
        &mock_slow,
        "#!/bin/sh\n\
         if [ \"$1\" = \"session\" ] && [ \"$2\" = \"list\" ]; then\n\
           printf '[{\"generation\":1,\"seq\":1,\"session\":\"s1111111111111111\",\"state\":\"idle\"},{\"generation\":1,\"seq\":2,\"session\":\"s2222222222222222\",\"state\":\"idle\"}]\\n'\n\
           exit 0\n\
         fi\n\
         if [ \"$1\" = \"session\" ] && [ \"$2\" = \"show\" ]; then\n\
           sleep 0.25\n\
           case \"$3\" in\n\
             s1111111111111111) printf '{\"session\":\"s1111111111111111\",\"name\":\"Good\",\"state\":\"idle\"}\\n'; exit 0 ;;\n\
             s2222222222222222) printf '{\"session\":\"s2222222222222222\",\"name\":\"New\",\"state\":\"idle\"}\\n'; exit 0 ;;\n\
             *) echo 'unknown session' >&2; exit 2 ;;\n\
           esac\n\
         fi\n\
         exit 1\n",
    );
    let _env = EnvRestore::set(&mock_slow);

    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws_a), Some("ko"));
    s.use_null_audio_backend();
    assert_eq!(s.remarks.lico_session.as_deref(), Some("Good"));

    // Race 2: Save "New" (slow check in-flight), then immediately revert back to "Good"!
    // Cancelling the in-flight check ensures final session stays "Good", NOT "New"!
    s.remarks.lico_session_input = "New".to_string();
    s.apply_action(Action::SaveLicoSession);
    assert!(s.has_pending_async_ui());
    s.remarks.lico_session_input = "Good".to_string();
    s.apply_action(Action::SaveLicoSession);
    thread::sleep(Duration::from_millis(650));
    s.poll_background_tasks();
    assert_eq!(
        s.remarks.lico_session.as_deref(),
        Some("Good"),
        "reverting to active name during check must cancel in-flight New"
    );
    assert_eq!(
        get_remarks_lico_session(&ws_a).expect("disk a").as_deref(),
        Some("Good")
    );

    // Race 3: Start verifying "New", then focus LicoSessionInput and type "Oth" before result arrives!
    // When "New" finishes, user's live typing "Oth" MUST NOT be overwritten!
    s.remarks.lico_session_input = "New".to_string();
    s.apply_action(Action::SaveLicoSession);
    s.apply_action(Action::FocusTextInput(TextInputTarget::LicoSessionInput));
    s.remarks.lico_session_input = "Oth".to_string();
    s.wait_for_background_jobs();
    assert_eq!(
        s.remarks.lico_session_input, "Oth",
        "in-flight verify completion must NOT clobber user typing in focused LicoSessionInput"
    );
    s.apply_action(Action::CommitText("er".to_string()));
    assert_eq!(s.remarks.lico_session_input, "Other");

    // Race 1: Start verifying "Good" in ws_a, then switch workspace to ws_b before result arrives!
    // ws_b MUST keep "Second" and NEVER be overwritten with "Good"!
    s.focused_text_input = None;
    s.remarks.lico_session_input = "Good".to_string();
    s.apply_action(Action::SaveLicoSession);
    assert!(s.has_pending_async_ui());
    s.apply_action(Action::OpenRecentProject(0)); // harmless if empty; reload directly via picker path
    // Switch workspace directly via file picker confirmation on ws_b:
    s.apply_action(Action::OpenFilePicker(
        vcue_gui_primitives::controls::FilePickerKind::ProjectFolder,
    ));
    if let Some(ref mut fp) = s.file_picker {
        fp.current_dir = ws_b.clone();
    }
    s.apply_action(Action::ConfirmPickerFolder);
    thread::sleep(Duration::from_millis(650));
    s.poll_background_tasks();
    assert_eq!(
        s.remarks.lico_session.as_deref(),
        Some("Second"),
        "switching to ws_b during ws_a verify must NOT overwrite ws_b's Lico session"
    );
    assert_eq!(
        get_remarks_lico_session(&ws_b).expect("disk b").as_deref(),
        Some("Second")
    );

    let _ = fs::remove_dir_all(&ws_a);
    let _ = fs::remove_dir_all(&ws_b);
}
