//! Regression tests verifying GUI remark writes/session updates route `fsync()` durability
//! through `WorkspaceFsyncWorker` off the UI thread while preserving atomic disk persistence
//! and synchronous flush-before-quit guarantees.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use vcue_core::{
    add_remark, create_gen09_sample_project, load_remarks, set_remarks_lico_session,
};
use vcue_gui::state::WorkbenchState;
use vcue_gui_primitives::controls::{Action, TextInputTarget};
use vcue_model::{RemarkContext, RemarkStatus};

fn fresh_ws(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(1);
    let dir = std::env::temp_dir().join(format!(
        "vcue_r62_remarks_async_fsync_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir ws");
    create_gen09_sample_project(&dir).expect("create sample project");
    dir
}

#[test]
fn r62_gui_remark_submit_runs_fsync_off_ui_thread_and_flushes_on_quit() {
    let _env_read = crate::common::env_read_guard();
    let ws = fresh_ws("submit_quit_flush");
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.flush_background_fsync();
    state.poll_background_tasks();
    let batches_before = state.fsync_completed_batches();

    // Slow down background fsync so any synchronous UI-thread fsync would be obvious and
    // we can deterministically observe the in-flight fsync batch right after SubmitRemark.
    state.set_fsync_test_delay(Duration::from_millis(450));

    state.apply_action(Action::FocusTextInput(TextInputTarget::RemarkInput));
    state.apply_action(Action::CommitText(
        "Async fsync durability check".to_string(),
    ));
    state.apply_action(Action::SubmitRemark);

    // 1. Atomic rename already persisted the remark on disk immediately.
    let store = load_remarks(&ws).expect("load remarks on disk");
    assert_eq!(store.remarks.len(), 1);
    assert_eq!(store.remarks[0].text, "Async fsync durability check");

    // 2. Durability fsync is queued on the background worker rather than blocking the UI thread.
    assert!(
        state.is_fsync_busy(),
        "SubmitRemark must queue vcue_remarks.json onto background fsync_worker"
    );
    assert!(
        state.has_pending_async_ui(),
        "event loop must stay awake while remark fsync is in flight"
    );
    assert_eq!(
        state.auto_saved_note,
        state.i18n.t("status.saving"),
        "footer note should reflect in-flight background fsync"
    );

    // 3. Quitting flushes the queued remark fsync batch synchronously before returning true.
    let should_exit = state.apply_action(Action::Quit);
    assert!(should_exit, "Action::Quit should succeed after flushing remark fsync");
    assert!(
        !state.is_fsync_busy(),
        "flush_all_saves_before_quit must drain remark fsync before exit"
    );
    assert!(
        state.fsync_completed_batches() > batches_before,
        "background fsync worker must complete the remark durability batch before quit"
    );
    assert_eq!(state.auto_saved_note, state.i18n.t("status.autosaved"));

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r62_gui_remark_mutations_queue_fsync_and_quit_surfaces_fsync_failure() {
    let _env_read = crate::common::env_read_guard();
    let ws = fresh_ws("mutations_and_error");
    // Core/CLI APIs keep their inline fsync behavior and persist directly to disk.
    let seeded = add_remark(
        &ws,
        "Seeded core remark",
        RemarkContext {
            tab: "watch".to_string(),
            shot_id: Some("sh_01".to_string()),
            local_frame: Some(0),
            global_frame: Some(0),
            ..RemarkContext::default()
        },
    )
    .expect("core add_remark");
    assert_eq!(seeded.id, "rem_0001");
    set_remarks_lico_session(&ws, Some("mock-session")).expect("core set_remarks_lico_session");

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    state.flush_background_fsync();
    state.poll_background_tasks();
    state.set_fsync_test_delay(Duration::from_millis(200));

    // 1. ResolveRemark queues background fsync and updates disk atomically.
    let b0 = state.fsync_completed_batches();
    state.apply_action(Action::ResolveRemark(0));
    assert!(state.is_fsync_busy(), "ResolveRemark must queue background fsync");
    state.flush_background_fsync();
    assert!(state.fsync_completed_batches() > b0);
    assert_eq!(
        load_remarks(&ws).expect("load").remarks[0].status,
        RemarkStatus::Done
    );

    // 2. Clearing Lico session from GUI queues background fsync and persists None on disk.
    let b1 = state.fsync_completed_batches();
    state.remarks.lico_session_input.clear();
    state.apply_action(Action::SaveLicoSession);
    assert!(
        state.is_fsync_busy(),
        "clearing Lico session must queue background fsync"
    );
    state.flush_background_fsync();
    assert!(state.fsync_completed_batches() > b1);
    assert_eq!(load_remarks(&ws).expect("load").lico_session, None);

    // 3. CarryForwardRemark queues background fsync and links parent_remark_id.
    let b2 = state.fsync_completed_batches();
    state.apply_action(Action::CarryForwardRemark(0));
    assert!(
        state.is_fsync_busy(),
        "CarryForwardRemark must queue background fsync"
    );
    state.flush_background_fsync();
    assert!(state.fsync_completed_batches() > b2);
    let after_cf = load_remarks(&ws).expect("load after carry-forward");
    assert_eq!(after_cf.remarks.len(), 2);
    assert_eq!(
        after_cf.remarks[1].parent_remark_id.as_deref(),
        Some("rem_0001")
    );

    // 4. Background fsync error on remark save is caught on Quit instead of silently exiting.
    state.set_fsync_test_delay(Duration::from_millis(50));
    state.inject_next_fsync_error_for_test("simulated remarks fsync I/O error".to_string());
    state.apply_action(Action::FocusTextInput(TextInputTarget::RemarkInput));
    state.apply_action(Action::CommitText("Remark hitting fsync failure".to_string()));
    state.apply_action(Action::SubmitRemark);

    let should_exit = state.apply_action(Action::Quit);
    assert!(
        !should_exit,
        "first Quit must stay open when remark background fsync fails"
    );
    assert!(state.pending_quit_confirm);
    assert!(
        state
            .disk_save_error()
            .is_some_and(|e| e.contains("simulated remarks fsync I/O error")),
        "expected fsync error banner, got {:?}",
        state.disk_save_error()
    );

    let _ = fs::remove_dir_all(&ws);
}
