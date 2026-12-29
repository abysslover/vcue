//! R38/R40 GUI P1 regression tests (v0.0.13):
//! 1. `hot_reload_external_project` follows external `selected_take_id` updates when the user was
//!    not explicitly previewing another version (never reviving stale `compare_take_id` so unseen
//!    takes can never be approved), while still preserving explicit previews of non-selected takes.
//! 2. `Undo` and `Redo` preserve externally added takes, repairs, and shot selections across
//!    `undo_after_queue`, `undo_pending`, and `undo_wait` scenarios.
//! 3. `handle_close_requested` (`WindowEvent::CloseRequested`) returns `false` and keeps the
//!    window open with a visible failure notice when the 5s save flush fails under lock contention,
//!    and saves cleanly + returns `true` when the lock releases in time.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use vcue_core::{create_gen09_sample_project, save_v4_workspace_pair};
use vcue_gui::{handle_close_requested, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::Action;
use vcue_gui_primitives::prefs::CONFIG_DIR_ENV;
use vcue_model::{
    ProjectHistoryV4, ProjectV4, Repair, RepairAfter, Take, PROJECT_V4_FILENAME,
};

struct OsFlockHolder {
    child: Child,
    release_flag: PathBuf,
}

impl OsFlockHolder {
    fn release(mut self) {
        let _ = fs::write(&self.release_flag, b"1");
        let _ = self.child.wait();
    }
}

fn spawn_os_flock_holder(ws: &Path, tag: &str) -> OsFlockHolder {
    let lock_path = ws.join("work/.vcue_workspace.lock");
    fs::create_dir_all(lock_path.parent().unwrap()).expect("mkdir work");
    let ready_flag = ws.join(format!("work/.lock_ready_{tag}"));
    let release_flag = ws.join(format!("work/.lock_release_{tag}"));
    let _ = fs::remove_file(&ready_flag);
    let _ = fs::remove_file(&release_flag);
    let script = format!(
        "touch '{}' && while [ ! -f '{}' ]; do sleep 0.02; done",
        ready_flag.display(),
        release_flag.display()
    );
    let child = Command::new("flock")
        .arg(&lock_path)
        .args(["sh", "-c", &script])
        .spawn()
        .expect("spawn flock");
    let deadline = Instant::now() + Duration::from_secs(3);
    while !ready_flag.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(ready_flag.exists(), "flock holder failed to acquire lock");
    OsFlockHolder {
        child,
        release_flag,
    }
}

static SEQ: AtomicU64 = AtomicU64::new(1);

fn serial_guard() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("vcue_r38_gui_p1_{tag}_{}_{}", std::process::id(), n));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn clone_take_with_id(src: &Take, new_id: &str, shot_id: &str) -> Take {
    let mut t = src.clone();
    t.id = new_id.to_string();
    t.shot_id = shot_id.to_string();
    t.parent_take_id = None;
    t.repair_id = None;
    t
}

fn setup_two_shot_workspace_with_alt_takes(ws: &Path) -> (String, String, String) {
    create_gen09_sample_project(ws).expect("init sample");
    let mut proj = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load");
    let hist = ProjectHistoryV4::new();
    let s1_id = proj.chapter.shot_ids[1].clone();
    let orig_tid = proj
        .shot(&s1_id)
        .and_then(|s| s.selected_take_id.clone())
        .expect("shot1 selected take");
    let base_take = proj.take(&orig_tid).expect("base take").clone();
    let alt1 = format!("{s1_id}_alt_0001");
    let alt2 = format!("{s1_id}_alt_0002");
    proj.takes.push(clone_take_with_id(&base_take, &alt1, &s1_id));
    proj.takes.push(clone_take_with_id(&base_take, &alt2, &s1_id));
    save_v4_workspace_pair(ws, &proj, &hist).expect("save");
    (orig_tid, alt1, alt2)
}

fn external_queue_add_take_and_select(ws: &Path, target_shot_id: &str, new_take_id: &str, add_repair: bool) {
    let mut proj = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load");
    let sample_take = proj.takes.first().expect("sample take").clone();
    let new_take = clone_take_with_id(&sample_take, new_take_id, target_shot_id);
    proj.takes.push(new_take);
    if let Some(sh) = proj.shot_mut(target_shot_id) {
        sh.selected_take_id = Some(new_take_id.to_string());
    }
    if add_repair {
        proj.repairs.push(Repair {
            id: format!("rep_ext_{new_take_id}"),
            base_take_id: new_take_id.to_string(),
            defect: [10, 20],
            before_frame: 8,
            after: RepairAfter::KeepAfter { frame: 24 },
            instruction: "external repair".to_string(),
            candidate_take_ids: Vec::new(),
            chosen_take_id: None,
        });
    }
    proj.save_atomic(ws.join(PROJECT_V4_FILENAME))
        .expect("save external");
}

#[test]
fn p1_1_hot_reload_follows_external_selected_take_unless_explicitly_previewing() {
    let _g = serial_guard();
    let cfg = temp_dir("p1_1_cfg");
    let ws = temp_dir("p1_1_ws");
    std::env::set_var(CONFIG_DIR_ENV, &cfg);

    let (orig_tid, alt1, _alt2) = setup_two_shot_workspace_with_alt_takes(&ws);
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.use_null_audio_backend();
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    state.apply_action(Action::SelectShot(1));
    state.wait_for_background_jobs();
    let shot1_id = state.current_shot().expect("shot1").id.clone();

    assert_eq!(
        state.active_preview_take().map(|t| t.id.as_str()),
        Some(orig_tid.as_str())
    );

    // 1. User is NOT previewing a different version (viewing the selected take).
    //    External batch queue registers `tk_queue_latest` and sets it as `selected_take_id`.
    external_queue_add_take_and_select(&ws, &shot1_id, "tk_queue_latest", false);
    assert!(state.poll_external_disk_changes());
    assert_eq!(
        state.current_shot().and_then(|s| s.selected_take_id.as_deref()),
        Some("tk_queue_latest")
    );
    assert_eq!(
        state.active_preview_take().map(|t| t.id.as_str()),
        Some("tk_queue_latest"),
        "hot_reload must switch preview to the newly selected external take instead of reviving stale compare_take_id"
    );
    // Approving now matches what is on screen (`tk_queue_latest`).
    state.apply_action(Action::ApproveSelectedTake);
    assert_eq!(
        state.current_shot().and_then(|s| s.approved_take_id.as_deref()),
        Some("tk_queue_latest")
    );

    // 2. Now user EXPLICITLY previews a non-selected version (`alt1`), then external queue updates
    //    `selected_take_id` on the SAME shot (`tk_queue_latest2`). Screen must stay on `alt1`,
    //    and clicking Approve MUST be blocked (never approve unseen `tk_queue_latest2`) with reason!
    state.apply_action(Action::PreviewShotTake(alt1.clone()));
    state.playing = false;
    assert_eq!(
        state.active_preview_take().map(|t| t.id.as_str()),
        Some(alt1.as_str())
    );
    external_queue_add_take_and_select(&ws, &shot1_id, "tk_queue_latest2", false);
    assert!(state.poll_external_disk_changes());
    assert_eq!(
        state.active_preview_take().map(|t| t.id.as_str()),
        Some(alt1.as_str()),
        "explicit preview of a non-selected version must still be preserved across external saves"
    );
    assert_eq!(
        state.current_shot().and_then(|s| s.selected_take_id.as_deref()),
        Some("tk_queue_latest2")
    );
    state.apply_action(Action::ApproveSelectedTake);
    assert_eq!(
        state.current_shot().and_then(|s| s.approved_take_id.as_deref()),
        Some("tk_queue_latest"),
        "ApproveSelectedTake must refuse approving unseen selected take while previewing a different version"
    );
    assert!(
        state.status_line.contains(&alt1) && state.status_line.contains("tk_queue_latest2"),
        "status_line must explain viewing vs selected mismatch, got: {}",
        state.status_line
    );
    let disk_after_refusal = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load disk");
    assert_eq!(
        disk_after_refusal
            .shot(&shot1_id)
            .and_then(|s| s.approved_take_id.as_deref()),
        Some("tk_queue_latest")
    );

    // Selecting the viewed version (`alt1`) aligns viewing == selected, so Approve succeeds on `alt1`.
    state.apply_action(Action::SelectTake(alt1.clone()));
    state.apply_action(Action::ApproveSelectedTake);
    assert_eq!(
        state.current_shot().and_then(|s| s.approved_take_id.as_deref()),
        Some(alt1.as_str())
    );

    std::env::remove_var(CONFIG_DIR_ENV);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn p1_2_undo_and_redo_preserve_external_queue_takes_repairs_and_selections() {
    let _g = serial_guard();
    let cfg = temp_dir("p1_2_cfg");
    let ws = temp_dir("p1_2_ws");
    std::env::set_var(CONFIG_DIR_ENV, &cfg);

    let (orig_tid, alt1, alt2) = setup_two_shot_workspace_with_alt_takes(&ws);
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    state.use_null_audio_backend();
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    state.apply_action(Action::SelectShot(1));
    state.wait_for_background_jobs();
    let shot0_id = state.project.chapter.shot_ids[0].clone();
    let shot1_id = state.project.chapter.shot_ids[1].clone();
    let base_takes = state.project.takes.len();

    // Case A: undo_after_queue + redo
    state.apply_action(Action::SelectTake(alt1.clone()));
    assert!(!state.dirty);
    external_queue_add_take_and_select(&ws, &shot0_id, "tk_queue_a", true);
    assert!(state.poll_external_disk_changes());
    assert_eq!(state.project.takes.len(), base_takes + 1);

    state.apply_action(Action::Undo);
    let disk_after_undo = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load disk");
    assert_eq!(
        disk_after_undo.shot(&shot1_id).and_then(|s| s.selected_take_id.as_deref()),
        Some(orig_tid.as_str()),
        "Undo must revert user's own shot selection"
    );
    assert!(
        disk_after_undo.take("tk_queue_a").is_some(),
        "Undo must NEVER delete externally registered queue take"
    );
    assert_eq!(
        disk_after_undo.shot(&shot0_id).and_then(|s| s.selected_take_id.as_deref()),
        Some("tk_queue_a"),
        "Undo must preserve external selection on shot0"
    );
    assert!(
        disk_after_undo.repair("rep_ext_tk_queue_a").is_some(),
        "Undo must preserve external repair"
    );

    // Another external take arrives between Undo and Redo
    external_queue_add_take_and_select(&ws, &shot0_id, "tk_queue_a2", false);
    assert!(state.poll_external_disk_changes());
    state.apply_action(Action::Redo);
    let disk_after_redo = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load disk");
    assert_eq!(
        disk_after_redo.shot(&shot1_id).and_then(|s| s.selected_take_id.as_deref()),
        Some(alt1.as_str()),
        "Redo must restore user's shot1 selection"
    );
    assert!(disk_after_redo.take("tk_queue_a").is_some());
    assert!(disk_after_redo.take("tk_queue_a2").is_some());
    assert_eq!(
        disk_after_redo.shot(&shot0_id).and_then(|s| s.selected_take_id.as_deref()),
        Some("tk_queue_a2"),
        "Redo must preserve external take & selection added between Undo and Redo"
    );

    // Case B: undo_pending (lock held -> two edits deferred -> external queue writes -> hot-reload -> Undo while still locked -> unlock -> flush)
    let holder = spawn_os_flock_holder(&ws, "case_b");

    state.apply_action(Action::SelectTake(orig_tid.clone()));
    state.apply_action(Action::SelectTake(alt2.clone()));
    assert!(state.dirty);
    external_queue_add_take_and_select(&ws, &shot0_id, "tk_queue_pending", false);
    assert!(state.poll_external_disk_changes());

    // Undo while lock is STILL held -> shot1 reverts alt2 -> orig_tid, keeping tk_queue_pending
    state.apply_action(Action::Undo);
    assert!(state.dirty);
    holder.release();

    let deadline = Instant::now() + Duration::from_secs(2);
    while state.dirty && Instant::now() < deadline {
        state.poll_background_tasks();
        thread::sleep(Duration::from_millis(25));
    }
    assert!(!state.dirty, "pending undo save must flush after lock release");
    let disk_pending = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load disk");
    assert_eq!(
        disk_pending.shot(&shot1_id).and_then(|s| s.selected_take_id.as_deref()),
        Some(orig_tid.as_str())
    );
    assert!(disk_pending.take("tk_queue_pending").is_some());
    assert_eq!(
        disk_pending.shot(&shot0_id).and_then(|s| s.selected_take_id.as_deref()),
        Some("tk_queue_pending")
    );

    // Case C: undo_wait (Undo deferred while lock held -> external writer writes -> unlock -> flush -> Redo preserves external take)
    state.apply_action(Action::SelectTake(alt1.clone()));
    assert!(!state.dirty);
    let holder2 = spawn_os_flock_holder(&ws, "case_c");
    state.apply_action(Action::Undo);
    assert!(state.dirty);
    external_queue_add_take_and_select(&ws, &shot0_id, "tk_queue_wait", false);
    holder2.release();

    let deadline2 = Instant::now() + Duration::from_secs(2);
    while state.dirty && Instant::now() < deadline2 {
        state.poll_background_tasks();
        thread::sleep(Duration::from_millis(25));
    }
    assert!(!state.dirty);
    let disk_wait_undo = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load disk");
    assert_eq!(
        disk_wait_undo.shot(&shot1_id).and_then(|s| s.selected_take_id.as_deref()),
        Some(orig_tid.as_str())
    );
    assert!(disk_wait_undo.take("tk_queue_wait").is_some());
    assert_eq!(
        disk_wait_undo.shot(&shot0_id).and_then(|s| s.selected_take_id.as_deref()),
        Some("tk_queue_wait")
    );

    state.apply_action(Action::Redo);
    let disk_wait_redo = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load disk");
    assert_eq!(
        disk_wait_redo.shot(&shot1_id).and_then(|s| s.selected_take_id.as_deref()),
        Some(alt1.as_str())
    );
    assert!(disk_wait_redo.take("tk_queue_wait").is_some());
    assert_eq!(
        disk_wait_redo.shot(&shot0_id).and_then(|s| s.selected_take_id.as_deref()),
        Some("tk_queue_wait")
    );

    std::env::remove_var(CONFIG_DIR_ENV);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn p1_3_close_requested_keeps_window_open_on_save_failure_and_closes_when_flushed() {
    let _g = serial_guard();
    let cfg = temp_dir("p1_3_cfg");
    let ws = temp_dir("p1_3_ws");
    std::env::set_var(CONFIG_DIR_ENV, &cfg);

    let (_orig_tid, alt1, _alt2) = setup_two_shot_workspace_with_alt_takes(&ws);
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.use_null_audio_backend();
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    state.apply_action(Action::SelectShot(1));
    state.wait_for_background_jobs();
    let shot1_id = state.current_shot().expect("shot1").id.clone();

    // Verify window.rs actually routes WindowEvent::CloseRequested through handle_close_requested
    let win_src = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/window.rs"),
    )
    .expect("read window.rs");
    assert!(
        win_src.contains("if handle_close_requested(&mut self.state)"),
        "WindowEvent::CloseRequested must check handle_close_requested before exiting"
    );

    // 1. Lock held longer than 5s -> first CloseRequested MUST return false and show failure notice.
    let holder = spawn_os_flock_holder(&ws, "case_close");

    state.apply_action(Action::SelectTake(alt1.clone()));
    assert!(state.dirty);

    let should_exit = handle_close_requested(&mut state);
    assert!(
        !should_exit,
        "CloseRequested must NOT exit when pending save fails after 5s timeout"
    );
    assert!(
        state.dirty && state.pending_quit_confirm,
        "state must remain dirty with quit confirm armed so notice is shown to user"
    );
    assert!(
        state.status_line.contains("저장") || state.status_line.to_ascii_lowercase().contains("save"),
        "status_line must explain save failure, got: {}",
        state.status_line
    );

    // 2. Now release lock and retry CloseRequested -> MUST flush save and return true!
    holder.release();
    let should_exit_after_unlock = handle_close_requested(&mut state);
    assert!(
        should_exit_after_unlock,
        "CloseRequested must save and exit cleanly once lock is released"
    );
    assert!(!state.dirty);
    let saved = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load saved");
    assert_eq!(
        saved.shot(&shot1_id).and_then(|s| s.selected_take_id.as_deref()),
        Some(alt1.as_str())
    );

    std::env::remove_var(CONFIG_DIR_ENV);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}
