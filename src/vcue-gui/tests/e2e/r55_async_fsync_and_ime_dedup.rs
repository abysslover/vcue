//! R55 (v0.0.40) Background `fsync()` durability worker & post-save `suppressed_ime_commit`
//! timestamp refresh — regression coverage for all 6 Reviewer criteria:
//! 1. Interactive saves do NOT block the UI thread on slow `fsync()`.
//! 2. `auto_saved_note` shows `"Saving..."` / `"저장 중..."` while `fsync()` is in flight and
//!    switches to `"Auto-saved"` / `"자동 저장됨"` ONLY after `fsync()` finishes.
//! 3. Additional edits made while an earlier `fsync()` is in flight keep `dirty == true` even
//!    after the earlier `fsync()` finishes, and older saves never overwrite newer edits.
//! 4. `Action::Quit` waits for in-flight `fsync()` before closing, and blocks first `q` if
//!    background `fsync()` fails.
//! 5. Own saves/fsyncs never trigger false external reloads, while real external changes during
//!    in-flight `fsync()` respect `WorkspaceLockGuard` and 3-way merge cleanly.
//! 6. Background `fsync()` failure displays the persistent 0.0.39 crimson error banner with the
//!    real reason until a subsequent save succeeds.

use cosmic_text::SwashCache;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use vcue_core::v4_sample::{SAMPLE_SHOT1_ID, SAMPLE_SHOT2_ID};
use vcue_core::{create_gen09_sample_project, load_v4_workspace, save_v4_workspace_pair};
use vcue_gui::paint::render_to_buffer;
use vcue_gui::state::{WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::{Action, Controls, TextInputTarget};
use vcue_gui_primitives::STATUS_FAIL;
use vcue_model::{ProjectHistoryV4, ProjectV4, HISTORY_V4_FILENAME, PROJECT_V4_FILENAME};

fn fresh_ws(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(1);
    let dir = std::env::temp_dir().join(format!(
        "vcue_r55_async_fsync_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir ws");
    create_gen09_sample_project(&dir).expect("create sample project");
    dir
}

fn wait_until_fsync_batches_gt(state: &mut WorkbenchState, prev: u64, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if state.fsync_completed_batches() > prev && !state.is_fsync_busy() {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    false
}

fn banner_metrics(state: &WorkbenchState) -> (usize, usize, bool) {
    let (w, h) = (1280usize, 800usize);
    let mut buf = vec![0u32; w * h];
    let mut controls = Controls::default();
    let mut fs_sys = crate::common::font_system();
    let mut swash = SwashCache::new();
    render_to_buffer(state, &mut controls, &mut fs_sys, &mut swash, &mut buf, w, h);
    let mut bg = 0usize;
    let mut red = 0usize;
    for y in 56..200 {
        let row = &buf[y * w..(y + 1) * w];
        bg += row.iter().filter(|&&c| c == 0xFF34_161A).count();
        red += row.iter().filter(|&&c| c == STATUS_FAIL).count();
    }
    let has_retry = (56..200).step_by(4).any(|y| {
        (w - 150..w - 14)
            .step_by(6)
            .any(|x| controls.hit_at(x as f32, y as f32) == Some(Action::SaveTimeline))
    });
    (bg, red, has_retry)
}

#[test]
fn criterion_2_autosaved_shows_saving_during_fsync_and_autosaved_only_after_completion() {
    let _env_read = crate::common::env_read_guard();
    let ws = fresh_ws("c2_saving_state");
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    state.apply_action(Action::SelectShot(0));
    state.flush_background_fsync();
    state.poll_background_tasks();
    state.set_fsync_test_delay(Duration::from_millis(600));
    let before = state.fsync_completed_batches();

    state.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    state.apply_action(Action::CommitText(" [저장중확인]".to_string()));

    let t0 = Instant::now();
    state.apply_action(Action::BlurTextInput);
    let blur_ms = t0.elapsed().as_millis();
    assert!(
        blur_ms < 450,
        "BlurTextInput must NOT block on 600ms background fsync (took {blur_ms}ms)"
    );

    // Immediately visible on disk via atomic rename, yet footer MUST NOT claim "자동 저장됨" yet!
    let proj_disk = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load project");
    assert!(proj_disk.shot(SAMPLE_SHOT1_ID).unwrap().title.ends_with(" [저장중확인]"));
    assert!(state.is_fsync_busy(), "background fsync must still be in flight");
    assert!(state.has_pending_async_ui(), "event loop must stay awake while fsync is busy");
    assert_eq!(
        state.auto_saved_note,
        state.i18n.t("status.saving"),
        "must show '저장 중...' while fsync is in flight, never '자동 저장됨'"
    );

    // Once background fsync completes and poll_background_tasks runs, flips to '자동 저장됨'
    assert!(wait_until_fsync_batches_gt(&mut state, before, Duration::from_secs(3)));
    assert!(
        state.poll_background_tasks(),
        "poll_background_tasks must notify UI repaint on fsync completion"
    );
    assert!(!state.is_fsync_busy());
    assert_eq!(state.auto_saved_note, state.i18n.t("status.autosaved"));

    let hist_disk = ProjectHistoryV4::load(ws.join(HISTORY_V4_FILENAME)).expect("load history");
    assert!(!hist_disk.undo_stack.is_empty());
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn criterion_3_edit_during_inflight_fsync_keeps_dirty_and_never_reorders_writes() {
    let _env_read = crate::common::env_read_guard();
    let ws = fresh_ws("c3_edit_during_fsync");
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    state.set_fsync_test_delay(Duration::from_millis(220));
    let b0 = state.fsync_completed_batches();

    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    state.apply_action(Action::SelectShot(0));
    state.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    state.apply_action(Action::CommitText(" [V1]".to_string()));
    state.apply_action(Action::BlurTextInput);
    assert!(state.is_fsync_busy());

    // Start edit #2 BEFORE fsync #1 completes (still focused, dirty = true)
    state.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    state.apply_action(Action::CommitText(" [V2]".to_string()));
    assert!(state.dirty);
    assert_eq!(state.auto_saved_note, state.i18n.t("status.unsaved"));

    // Wait for fsync #1 to complete and poll background tasks
    assert!(wait_until_fsync_batches_gt(&mut state, b0, Duration::from_secs(3)));
    state.poll_background_tasks();
    assert!(
        state.dirty,
        "completion of earlier fsync #1 MUST NOT clear dirty while edit #2 is unsaved"
    );
    assert_eq!(
        state.auto_saved_note,
        state.i18n.t("status.unsaved"),
        "must remain Unsaved after earlier fsync finishes"
    );

    // Now blur edit #2 -> wait for fsync #2 -> verify V2 is on disk (never overwritten by V1!)
    let b1 = state.fsync_completed_batches();
    state.apply_action(Action::BlurTextInput);
    assert!(wait_until_fsync_batches_gt(&mut state, b1, Duration::from_secs(3)));
    state.poll_background_tasks();
    assert!(!state.dirty);
    assert_eq!(state.auto_saved_note, state.i18n.t("status.autosaved"));

    let disk = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load disk");
    assert!(
        disk.shot(SAMPLE_SHOT1_ID).unwrap().title.ends_with(" [V1] [V2]"),
        "latest edit [V2] must be preserved on disk, got: {}",
        disk.shot(SAMPLE_SHOT1_ID).unwrap().title
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn criterion_4_quit_waits_for_inflight_fsync_and_blocks_first_q_if_fsync_fails() {
    let _env_read = crate::common::env_read_guard();
    // 4a. Normal quit waits until in-flight fsync finishes durably
    let ws1 = fresh_ws("c4_quit_wait");
    let mut s1 = WorkbenchState::load_workspace_with_lang(Some(&ws1), Some("ko"));
    s1.set_fsync_test_delay(Duration::from_millis(180));
    let b0 = s1.fsync_completed_batches();

    s1.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    s1.apply_action(Action::SelectShot(0));
    s1.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    s1.apply_action(Action::CommitText(" [종료대기]".to_string()));
    s1.apply_action(Action::BlurTextInput);
    assert!(s1.is_fsync_busy());

    let t_quit = Instant::now();
    assert!(s1.apply_action(Action::Quit), "quit after successful fsync must close");
    assert!(
        t_quit.elapsed() >= Duration::from_millis(100),
        "Quit must wait for in-flight fsync before closing (elapsed {:?})",
        t_quit.elapsed()
    );
    assert!(s1.fsync_completed_batches() > b0);
    assert!(!s1.is_fsync_busy());
    let _ = fs::remove_dir_all(&ws1);

    // 4b. Quit during a failing background fsync MUST block first `q` and show banner/error
    let ws2 = fresh_ws("c4_quit_fail");
    let mut s2 = WorkbenchState::load_workspace_with_lang(Some(&ws2), Some("ko"));
    s2.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    s2.apply_action(Action::SelectShot(0));
    s2.flush_background_fsync();
    s2.set_fsync_test_delay(Duration::from_millis(80));
    s2.inject_next_fsync_error_for_test("simulated EIO on background fsync".to_string());

    s2.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    s2.apply_action(Action::CommitText(" [종료실패]".to_string()));
    s2.apply_action(Action::BlurTextInput);

    assert!(
        !s2.apply_action(Action::Quit),
        "first Quit MUST be blocked when background fsync fails"
    );
    assert!(s2.pending_quit_confirm);
    let err = s2.disk_save_error().expect("disk_save_error must record background fsync error");
    assert!(err.contains("simulated EIO"), "got: {err}");
    assert_eq!(s2.auto_saved_note, s2.i18n.t("status.save_failed_note"));

    // Second Quit confirms discarding/closing
    assert!(s2.apply_action(Action::Quit), "second Quit confirms exit");
    let _ = fs::remove_dir_all(&ws2);
}

#[test]
fn criterion_5_external_edit_during_fsync_merges_and_own_save_never_self_reloads() {
    let _env_read = crate::common::env_read_guard();
    let ws = fresh_ws("c5_external_during_fsync");
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    state.set_fsync_test_delay(Duration::from_millis(220));

    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    state.apply_action(Action::SelectShot(0));
    state.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    state.apply_action(Action::CommitText(" [LOCAL_S1]".to_string()));
    state.apply_action(Action::BlurTextInput);
    assert!(state.is_fsync_busy());

    // Own save & in-flight fsync MUST NOT be mistaken for an external disk modification
    assert!(
        !state.poll_external_disk_changes(),
        "own save/fsync must NEVER trigger false external hot-reload"
    );

    // While fsync is STILL in flight, external CLI modifies Shot 2 under WorkspaceLockGuard
    let (mut ext_proj, ext_hist) = load_v4_workspace(&ws).expect("external load");
    assert!(ext_proj.shot(SAMPLE_SHOT1_ID).unwrap().title.ends_with(" [LOCAL_S1]"));
    ext_proj.shot_mut(SAMPLE_SHOT2_ID).unwrap().title = "EXTERNAL_SHOT2_TITLE".to_string();
    save_v4_workspace_pair(&ws, &ext_proj, &ext_hist).expect("external save");

    // Local edit to Shot 1 right after external save triggers 3-way merge preserving BOTH!
    state.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    state.apply_action(Action::CommitText(" [LOCAL_S1_B]".to_string()));
    state.apply_action(Action::BlurTextInput);
    state.flush_background_fsync();
    state.poll_background_tasks();

    assert!(
        !state.poll_external_disk_changes(),
        "post-merge own save must not self-reload"
    );
    let final_disk = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load merged");
    assert!(final_disk.shot(SAMPLE_SHOT1_ID).unwrap().title.ends_with(" [LOCAL_S1] [LOCAL_S1_B]"));
    assert_eq!(final_disk.shot(SAMPLE_SHOT2_ID).unwrap().title, "EXTERNAL_SHOT2_TITLE");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn criterion_6_background_fsync_failure_shows_0039_banner_and_recovers_on_retry() {
    let _env_read = crate::common::env_read_guard();
    let ws = fresh_ws("c6_bg_fail_banner");
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    state.apply_action(Action::SelectShot(0));
    state.flush_background_fsync();
    let b0 = state.fsync_completed_batches();
    state.inject_next_fsync_error_for_test("fsync EIO: disk writeback failed".to_string());

    state.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    state.apply_action(Action::CommitText(" [배너테스트]".to_string()));
    state.apply_action(Action::BlurTextInput);

    assert!(wait_until_fsync_batches_gt(&mut state, b0, Duration::from_secs(3)));
    assert!(state.poll_background_tasks());

    let err = state
        .disk_save_error()
        .expect("background fsync failure must populate disk_save_error");
    assert!(err.contains("EIO"), "banner reason must preserve exact error, got: {err}");
    assert!(state.dirty, "background fsync failure must set dirty=true");
    assert_eq!(state.auto_saved_note, state.i18n.t("status.save_failed_note"));

    let (bg_px, red_px, has_retry) = banner_metrics(&state);
    assert!(bg_px > 5_000 && red_px > 400 && has_retry, "0.0.39 red banner must render");

    // Click Retry Save (`Action::SaveTimeline`) -> succeeds -> banner clears & footer becomes Auto-saved
    state.apply_action(Action::SaveTimeline);
    state.flush_background_fsync();
    state.poll_background_tasks();
    assert!(state.disk_save_error().is_none());
    assert!(!state.dirty);
    assert_eq!(state.auto_saved_note, state.i18n.t("status.autosaved"));
    let (bg_after, _, retry_after) = banner_metrics(&state);
    assert_eq!(bg_after, 0);
    assert!(!retry_after);

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn ime_dedup_timestamp_is_refreshed_after_blur_save_completes() {
    let _env_read = crate::common::env_read_guard();
    let ws = fresh_ws("ime_post_save");
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    state.apply_action(Action::SelectShot(0));

    state.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    state.apply_action(Action::SelectAllText);
    state.apply_action(Action::CommitText("테스트".to_string()));
    state.apply_action(Action::SetImePreedit(Some("끝".to_string())));

    // Click another input during IME preedit: commits "끝", saves to disk, and refreshes dedup timestamp AFTER save
    state.dispatch_click_with_blur_remap(Action::FocusTextInput(TextInputTarget::RemarkInput));
    state.apply_action(Action::SetImePreedit(None));
    state.apply_action(Action::CommitText("끝".to_string()));

    let on_disk = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load disk project");
    assert_eq!(on_disk.shot(SAMPLE_SHOT1_ID).unwrap().title, "테스트끝");
    assert!(
        state.remarks.input_text.is_empty(),
        "trailing duplicate IME CommitText must be suppressed and never leak into RemarkInput"
    );

    state.flush_background_fsync();
    assert!(state.disk_save_error().is_none());
    let _ = fs::remove_dir_all(&ws);
}

fn spawn_flock_holder(ws: &Path, hold_secs: f32) -> Child {
    fs::create_dir_all(ws.join("work")).expect("create work dir");
    let c = Command::new("flock")
        .arg("work/.vcue_workspace.lock")
        .args(["sleep", &format!("{hold_secs:.2}")])
        .current_dir(ws)
        .spawn()
        .expect("spawn flock holder");
    thread::sleep(Duration::from_millis(120));
    c
}

#[test]
fn v0041_lock_wait_retry_slow_fsync_updates_status_line_without_overwriting_newer_status() {
    let _env_read = crate::common::env_read_guard();
    let ws = fresh_ws("v0041_lock_retry_status_line");
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    state.apply_action(Action::SelectShot(0));
    state.flush_background_fsync();
    state.poll_background_tasks();

    // Part A: Lock held -> edit & blur defers -> retry while locked sets waiting status ->
    // lock releases -> retry saves with slow fsync ("저장 중...") -> fsync completes ->
    // BOTH auto_saved_note AND status_line transition from "저장 중..." to "자동 저장됨".
    let mut holder = spawn_flock_holder(&ws, 0.7);
    state.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    state.apply_action(Action::CommitText(" [잠금대기1]".to_string()));
    state.apply_action(Action::BlurTextInput);
    assert!(state.has_pending_workspace_save(), "save must defer while external lock is held");

    // Let one retry attempt fire while lock is still held so status_line becomes save_waiting_lock.
    thread::sleep(Duration::from_millis(300));
    state.poll_background_tasks();
    assert_eq!(state.status_line, state.i18n.t("status.save_waiting_lock"));

    // Wait for flock holder (and its child `sleep`) to exit so the OS flock fd is actually released,
    // and inject slow fsync delay before the next retry fires.
    let _ = holder.wait();
    state.set_fsync_test_delay(Duration::from_millis(250));
    let b0 = state.fsync_completed_batches();

    let deadline = Instant::now() + Duration::from_secs(3);
    while state.has_pending_workspace_save() && Instant::now() < deadline {
        state.poll_background_tasks();
        thread::sleep(Duration::from_millis(30));
    }
    assert!(!state.has_pending_workspace_save(), "deferred save must succeed once lock releases");
    assert!(state.is_fsync_busy(), "slow fsync must still be in flight");
    assert_eq!(state.auto_saved_note, state.i18n.t("status.saving"));
    assert_eq!(
        state.status_line,
        state.i18n.t("status.saving"),
        "status_line temporarily reflects '저장 중...' while fsync is in flight"
    );

    assert!(wait_until_fsync_batches_gt(&mut state, b0, Duration::from_secs(3)));
    assert!(
        state.poll_background_tasks(),
        "poll_background_tasks must trigger redraw when fsync finishes"
    );
    assert!(!state.is_fsync_busy());
    assert_eq!(state.auto_saved_note, state.i18n.t("status.autosaved"));
    assert_eq!(
        state.status_line,
        state.i18n.t("status.autosaved"),
        "status_line MUST NOT remain stuck on '저장 중...' after fsync completes"
    );

    // Part B: Same lock wait -> retry -> slow fsync, EXCEPT another user action writes a new
    // status_line before fsync completes. Completing fsync MUST preserve the newer status_line.
    state.set_fsync_test_delay(Duration::ZERO);
    let mut holder2 = spawn_flock_holder(&ws, 0.7);
    state.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    state.apply_action(Action::CommitText(" [잠금대기2]".to_string()));
    state.apply_action(Action::BlurTextInput);
    assert!(state.has_pending_workspace_save());

    thread::sleep(Duration::from_millis(300));
    state.poll_background_tasks();
    assert_eq!(state.status_line, state.i18n.t("status.save_waiting_lock"));

    let _ = holder2.wait();
    state.set_fsync_test_delay(Duration::from_millis(250));
    let b1 = state.fsync_completed_batches();

    let deadline2 = Instant::now() + Duration::from_secs(3);
    while state.has_pending_workspace_save() && Instant::now() < deadline2 {
        state.poll_background_tasks();
        thread::sleep(Duration::from_millis(30));
    }
    assert!(state.is_fsync_busy());
    assert_eq!(state.status_line, state.i18n.t("status.saving"));

    // User performs another action that sets status_line while fsync is still running.
    state.apply_action(Action::ToggleAudioOutput);
    let user_status = state.status_line.clone();
    assert_ne!(user_status, state.i18n.t("status.saving"));

    assert!(wait_until_fsync_batches_gt(&mut state, b1, Duration::from_secs(3)));
    state.poll_background_tasks();
    assert_eq!(state.auto_saved_note, state.i18n.t("status.autosaved"));
    assert_eq!(
        state.status_line, user_status,
        "fsync completion MUST NOT overwrite a status_line written by a newer user action"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn v0041_history_save_worker_enqueues_fsync_before_clearing_busy_so_quit_catches_error() {
    let _env_read = crate::common::env_read_guard();
    let ws = fresh_ws("v0041_history_handoff_order");
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    state.flush_background_fsync();
    state.poll_background_tasks();

    state.set_fsync_test_delay(Duration::from_millis(120));
    state.inject_next_fsync_error_for_test("simulated EIO on history fsync".to_string());

    // SelectShot dispatches HistorySaveWorker -> FsyncQueue. Immediately quitting must never slip
    // through an idle gap between HistorySaveWorker clearing `writing` and FsyncQueue enqueueing.
    state.apply_action(Action::SelectShot(1));
    assert!(
        !state.apply_action(Action::Quit),
        "first Quit MUST catch the background fsync error handed off from HistorySaveWorker"
    );
    assert!(state.pending_quit_confirm);
    let err = state
        .disk_save_error()
        .expect("disk_save_error must report history fsync failure");
    assert!(err.contains("simulated EIO on history fsync"), "got: {err}");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn v0041_blur_does_not_revive_expired_suppressed_ime_commit() {
    let _env_read = crate::common::env_read_guard();
    let ws = fresh_ws("v0041_ime_no_revive_expired");
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    state.apply_action(Action::SelectShot(0));

    // Step 1: Compose preedit "끝" and blur so suppressed_ime_commit = Some(("끝", t0)),
    // simulating an OS that never sends a trailing Ime::Commit("끝").
    state.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    state.apply_action(Action::SelectAllText);
    state.apply_action(Action::CommitText("초기".to_string()));
    state.apply_action(Action::SetImePreedit(Some("끝".to_string())));
    state.apply_action(Action::BlurTextInput);

    // Step 2: Let IME_DEDUP_WINDOW (800ms) expire.
    thread::sleep(Duration::from_millis(860));

    // Step 3: Focus and blur WITHOUT any IME preedit; this blur MUST NOT revive the expired "끝".
    state.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    state.apply_action(Action::BlurTextInput);

    // Step 4: Focus and legitimately type "끝" -> MUST be accepted, not dropped as duplicate!
    state.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    state.apply_action(Action::CommitText("끝".to_string()));
    state.apply_action(Action::BlurTextInput);
    state.flush_background_fsync();

    let on_disk = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load disk project");
    assert_eq!(
        on_disk.shot(SAMPLE_SHOT1_ID).unwrap().title,
        "초기끝끝",
        "later legitimate input '끝' must NOT be dropped due to an expired suppression revived by blur"
    );

    let _ = fs::remove_dir_all(&ws);
}
