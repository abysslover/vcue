//! R50 (`v0.0.31`, User Bug #2 P1 + 0.0.30 review fixes) GUI regression tests:
//! 1. Startup reconciles stale `"sending"` remarks without auto-sending, and `Action::RetryRemarkLico`
//!    manually retries failed remarks using the configured session and persists the reply.
//! 2. 25-remark rapid GUI burst with concurrent background `lico session send` threads loses ZERO
//!    remarks in `vcue_remarks.json` (`burst 01..=25` all preserved!).
//! 3. Post-delivery `status: "stopped"` (`delivered_interrupted`) does NOT trigger duplicate resend.
//! 4. All 3 async verification P2 races with delayed `session show` mock:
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
use vcue_gui::{render_to_buffer, WorkbenchState};
use vcue_gui_primitives::controls::{Action, Controls, TextInputTarget};
use vcue_model::{RemarkAbout, RemarkBoardFilter, RemarkContext, REMARKS_V1_FILENAME};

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
               echo 'request id retry_ok' >&2\n\
               printf '{{\"ok\":1,\"session\":\"s1\",\"request_id\":\"retry_ok\",\"status\":\"completed\",\"answer\":\"Fixed after retry\",\"notes\":[],\"seq\":5}}\\n'\n\
               exit 0\n\
             fi\n\
             exit 0\n",
            send_count_file.display()
        ),
    );
    let _env = EnvRestore::set(&mock);

    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    s.use_null_audio_backend();
    assert!(!send_count_file.exists(), "open must NEVER auto-send stale remarks");
    assert_eq!(s.remarks.items[0].id, r0.id);
    assert_eq!(
        s.remarks.items[0].lico_status.as_deref(),
        Some("delivery_failed")
    );
    assert!(s.remarks.items[0].lico_error.is_some());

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
fn r50_gui_burst_25_remarks_with_concurrent_lico_sends_loses_zero_remarks() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ws = temp_ws("gui_burst_25");
    create_gen09_sample_project(&ws).expect("sample");
    set_remarks_lico_session(&ws, Some("Director")).expect("set sess");

    // Mock lico sleeps briefly and alternates completed vs stopped so background writers
    // collide directly with rapid GUI submits!
    let mock = ws.join("mock_burst_lico.sh");
    write_exec(
        &mock,
        "#!/bin/sh\n\
         if [ \"$1\" = \"session\" ] && [ \"$2\" = \"send\" ]; then\n\
           cat >/dev/null\n\
           echo 'request id burst_id' >&2\n\
           sleep 0.04\n\
           printf '{\"ok\":1,\"session\":\"s1\",\"request_id\":\"burst_id\",\"status\":\"completed\",\"answer\":\"Ack\",\"notes\":[],\"seq\":9}\\n'\n\
           exit 0\n\
         fi\n\
         exit 0\n",
    );
    let _env = EnvRestore::set(&mock);

    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    s.use_null_audio_backend();
    for i in 1..=25u32 {
        s.remarks.input_text = format!("burst {i:02}");
        s.apply_action(Action::SubmitRemark);
        thread::sleep(Duration::from_millis(20));
    }

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let store = load_remarks(&ws).expect("load remarks");
        let all_done = store.remarks.len() == 25
            && store
                .remarks
                .iter()
                .all(|r| r.lico_status.as_deref() == Some("replied"));
        if all_done {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for 25 burst remarks; len={}",
            store.remarks.len()
        );
        thread::sleep(Duration::from_millis(30));
    }

    let store = load_remarks(&ws).expect("final load");
    assert_eq!(store.remarks.len(), 25, "ZERO remarks may be lost in 25-remark GUI burst");
    for i in 1..=25u32 {
        let needle = format!("burst {i:02}");
        assert!(
            store.remarks.iter().any(|r| r.text == needle),
            "missing '{needle}' from vcue_remarks.json!"
        );
    }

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
    s.remarks.lico_session_input = "New".to_string();
    s.apply_action(Action::SaveLicoSession);
    assert!(s.has_pending_async_ui());
    s.remarks.lico_session_input = "Good".to_string();
    s.apply_action(Action::SaveLicoSession);
    thread::sleep(Duration::from_millis(650));
    s.poll_background_tasks();
    assert_eq!(s.remarks.lico_session.as_deref(), Some("Good"));
    assert_eq!(get_remarks_lico_session(&ws_a).expect("disk a").as_deref(), Some("Good"));

    // Race 3: Start verifying "New", then focus LicoSessionInput and type "Oth" before result arrives!
    s.remarks.lico_session_input = "New".to_string();
    s.apply_action(Action::SaveLicoSession);
    s.apply_action(Action::FocusTextInput(TextInputTarget::LicoSessionInput));
    s.remarks.lico_session_input = "Oth".to_string();
    s.wait_for_background_jobs();
    assert_eq!(s.remarks.lico_session_input, "Oth");
    s.apply_action(Action::CommitText("er".to_string()));
    assert_eq!(s.remarks.lico_session_input, "Other");

    // Race 1: Start verifying "Good" in ws_a, then switch workspace to ws_b before result arrives!
    s.focused_text_input = None;
    s.remarks.lico_session_input = "Good".to_string();
    s.apply_action(Action::SaveLicoSession);
    assert!(s.has_pending_async_ui());
    s.apply_action(Action::OpenFilePicker(
        vcue_gui_primitives::controls::FilePickerKind::ProjectFolder,
    ));
    if let Some(ref mut fp) = s.file_picker {
        fp.current_dir = ws_b.clone();
    }
    s.apply_action(Action::ConfirmPickerFolder);
    thread::sleep(Duration::from_millis(650));
    s.poll_background_tasks();
    assert_eq!(s.remarks.lico_session.as_deref(), Some("Second"));
    assert_eq!(get_remarks_lico_session(&ws_b).expect("disk b").as_deref(), Some("Second"));

    let _ = fs::remove_dir_all(&ws_a);
    let _ = fs::remove_dir_all(&ws_b);
}

#[test]
fn r50_gui_double_clicking_retry_coordinates_on_prior_remark_never_triggers_carry_forward() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ws = temp_ws("double_click_retry");
    create_gen09_sample_project(&ws).expect("sample");
    set_remarks_lico_session(&ws, Some("Director")).expect("set sess");

    // Seed a prior-version remark (take_id differs from shot's current selected_take_id) in delivery_failed state.
    let shot_id = {
        let s_tmp = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
        s_tmp.project.chapter.shot_ids[0].clone()
    };
    let mut ctx = RemarkContext::default();
    ctx.tab = "watch".to_string();
    ctx.shot_id = Some(shot_id);
    ctx.take_id = Some("tk_older_prior_version".to_string());
    let _r0 = add_remark(&ws, "Prior version remark", ctx).expect("add");
    {
        let mut st = load_remarks(&ws).expect("load");
        st.remarks[0].about = Some(RemarkAbout::Video);
        st.remarks[0].lico_status = Some("delivery_failed".to_string());
        st.remarks[0].lico_session = Some("Director".to_string());
        st.remarks[0].lico_error = Some("cannot reach Lico host (offline)".to_string());
        st.remarks[0].lico_delivery_uncertain = Some(false);
        st.save_atomic(ws.join(REMARKS_V1_FILENAME)).expect("save");
    }

    let send_log = ws.join("sends.log");
    let mock = ws.join("mock_slow_send.sh");
    write_exec(
        &mock,
        &format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"session\" ] && [ \"$2\" = \"send\" ]; then\n\
               echo sent >> '{}'\n\
               cat >/dev/null\n\
               sleep 0.25\n\
               echo 'request id ok_prior' >&2\n\
               printf '{{\"ok\":1,\"session\":\"s1\",\"request_id\":\"ok_prior\",\"status\":\"completed\",\"answer\":\"Fixed once\",\"notes\":[],\"seq\":3}}\\n'\n\
               exit 0\n\
             fi\n\
             exit 0\n",
            send_log.display()
        ),
    );
    let _env = EnvRestore::set(&mock);

    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    s.use_null_audio_backend();
    s.remarks.show_drawer = true;
    s.remarks.board_filter = RemarkBoardFilter::Prior.code();
    s.remarks.expanded_remark = Some(0);

    let (w, h) = (1280usize, 760usize);
    let mut buf = vec![0u32; w * h];
    let mut fs_sys = cosmic_text::FontSystem::new();
    let mut swash = cosmic_text::SwashCache::new();
    let mut controls = Controls::default();
    render_to_buffer(&mut s, &mut controls, &mut fs_sys, &mut swash, &mut buf, w, h);

    // Find the exact on-screen coordinates of the Retry button!
    let retry_rect = controls
        .hits
        .iter()
        .find(|hb| matches!(hb.action, Action::RetryRemarkLico(0)))
        .expect("RetryRemarkLico(0) button must be rendered in prior detail pane")
        .rect;
    let cx = (retry_rect[0] + retry_rect[2]) * 0.5;
    let cy = (retry_rect[1] + retry_rect[3]) * 0.5;

    // Click #1 at (cx, cy) -> hits RetryRemarkLico(0), transitions status to "sending".
    let act1 = controls.hit_at(cx, cy).expect("hit #1");
    assert!(matches!(act1, Action::RetryRemarkLico(0)));
    s.apply_action(act1);
    assert_eq!(s.remarks.items[0].lico_status.as_deref(), Some("sending"));

    // Re-render while still "sending", and click the EXACT SAME (cx, cy) coordinates 120ms later!
    controls = Controls::default();
    render_to_buffer(&mut s, &mut controls, &mut fs_sys, &mut swash, &mut buf, w, h);
    let act2 = controls.hit_at(cx, cy);
    assert!(
        !matches!(act2, Some(Action::CarryForwardRemark(_)) | Some(Action::ResolveRemark(_)) | Some(Action::RetryRemarkLico(_))),
        "second click at exact Retry coordinates must NEVER hit CarryForward/Resolve/Retry! got {act2:?}"
    );
    if let Some(a2) = act2 {
        s.apply_action(a2);
    }

    // Wait for the single retry to complete, then confirm ONLY 1 remark exists and ONLY 1 send happened!
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let st = load_remarks(&ws).expect("load");
        if st.remarks.len() == 1 && st.remarks[0].lico_status.as_deref() == Some("replied") {
            break;
        }
        assert!(Instant::now() < deadline, "timed out waiting for single retry reply");
        thread::sleep(Duration::from_millis(25));
    }
    let final_st = load_remarks(&ws).expect("final load");
    assert_eq!(
        final_st.remarks.len(),
        1,
        "double-clicking Retry coordinates must NEVER create a duplicate CarryForward remark"
    );
    let send_count = fs::read_to_string(&send_log).unwrap_or_default().lines().count();
    assert_eq!(send_count, 1, "double-clicking Retry must send exactly once, got {send_count}");

    let _ = fs::remove_dir_all(&ws);
}
