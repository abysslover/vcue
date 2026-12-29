//! R33 P1-2, P1-3, P1-4, P1-5 & P2-2 regression tests using real OS `flock`:
//! - P1-2: `hot_reload_external_project` 3-way merges instead of overwriting pending local saves.
//! - P1-3: `ForceQuit` flushes pending workspace save before closing (and reports failure if blocked).
//! - P1-4: Finished repair (`CandidateBuilt`), `ApproveSelectedTake`, `Undo`, and `Redo` survive
//!         lock contention without rolling back, discarding takes, or falsely saying "Nothing to undo".
//! - P1-5: User actions (`SelectTake`, `Undo`, `Redo`, `CycleShotTier`, `ToggleSheetLock`,
//!         `ApproveSelectedTake`) stay fast and never read full-workspace media on the UI thread.
//! - P2-2: Deferred save retries use non-blocking `flock` with backoff so window turns never block.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use vcue_core::create_gen09_sample_project;
use vcue_gui::{WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::Action;
use vcue_gui_primitives::prefs::CONFIG_DIR_ENV;
use vcue_model::{ProjectV4, PROJECT_V4_FILENAME};

static SERIAL: OnceLock<Mutex<()>> = OnceLock::new();

fn serial_guard() -> std::sync::MutexGuard<'static, ()> {
    SERIAL
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let p = std::env::temp_dir().join(format!(
        "vcue_r33_p1_{}_{}_{}",
        tag,
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&p).expect("create temp dir");
    p
}

fn read_thread_rchar_bytes() -> u64 {
    let Ok(txt) = fs::read_to_string("/proc/thread-self/io") else {
        return 0;
    };
    for line in txt.lines() {
        if let Some(rest) = line.strip_prefix("rchar:") {
            if let Ok(v) = rest.trim().parse::<u64>() {
                return v;
            }
        }
    }
    0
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

fn spawn_flock_writer_then_hold(
    ws: &Path,
    write_after_secs: f32,
    total_hold_secs: f32,
    target_shot_id: &str,
    new_title: &str,
) -> Child {
    fs::create_dir_all(ws.join("work")).expect("create work dir");
    let remain = (total_hold_secs - write_after_secs).max(0.0);
    let script = format!(
        "sleep {write_after_secs:.2}; \
         jq '(.shots[] | select(.id==\"{target_shot_id}\") | .title) = \"{new_title}\"' vcue_project.json > .ext.tmp && \
         mv .ext.tmp vcue_project.json; \
         sleep {remain:.2}"
    );
    let c = Command::new("flock")
        .arg("work/.vcue_workspace.lock")
        .args(["bash", "-c", &script])
        .current_dir(ws)
        .spawn()
        .expect("spawn flock writer");
    thread::sleep(Duration::from_millis(120));
    c
}

fn setup_sample_with_second_take(ws: &Path) -> (String, String, String, String) {
    create_gen09_sample_project(ws).expect("create sample");
    let mut proj = ProjectV4::load(&ws.join(PROJECT_V4_FILENAME)).expect("load sample");
    let shot_id = proj.chapter.shot_ids[1].clone();
    let other_shot_id = proj.chapter.shot_ids[0].clone();
    let base_take = proj
        .takes
        .iter()
        .find(|t| t.shot_id == shot_id)
        .cloned()
        .expect("shot1 take");
    let old_take_id = base_take.id.clone();
    let mut alt = base_take;
    alt.id = format!("{old_take_id}_alt");
    let new_take_id = alt.id.clone();
    proj.takes.push(alt);
    proj.save_atomic(&ws.join(PROJECT_V4_FILENAME))
        .expect("save sample with alt take");
    (shot_id, old_take_id, new_take_id, other_shot_id)
}

#[test]
fn p1_2_and_p2_2_write_then_hold_merges_without_overwriting_and_retries_nonblockingly() {
    let _g = serial_guard();
    let cfg = temp_dir("p1_2_cfg");
    let ws = temp_dir("p1_2_ws");
    std::env::set_var(CONFIG_DIR_ENV, &cfg);

    let (shot_id, _old_tid, new_tid, other_shot_id) = setup_sample_with_second_take(&ws);
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    assert!(state.project_loaded);
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    state.apply_action(Action::SelectShot(1));
    state.wait_for_background_jobs();

    // External writer holds lock for 1.8s and writes another shot's title at 0.35s.
    let mut child = spawn_flock_writer_then_hold(&ws, 0.35, 1.8, &other_shot_id, "EXTERNAL_TITLE");

    state.apply_action(Action::SelectTake(new_tid.clone()));
    assert_eq!(
        state.project.shot(&shot_id).unwrap().selected_take_id.as_deref(),
        Some(new_tid.as_str())
    );

    // Wait until external write happened (0.6s) while external STILL holds the lock (until 1.8s),
    // then trigger hot-reload and run non-blocking window turns.
    let mut worst_turn_ms = 0u128;
    let start = Instant::now();
    let mut saw_external_merge = false;
    while start.elapsed() < Duration::from_millis(2600) {
        let t0 = Instant::now();
        state.poll_background_tasks();
        if start.elapsed() > Duration::from_millis(550) && !saw_external_merge {
            if state.poll_external_disk_changes() {
                saw_external_merge = true;
                assert_eq!(
                    state.project.shot(&shot_id).unwrap().selected_take_id.as_deref(),
                    Some(new_tid.as_str()),
                    "hot-reload while save is pending must NOT wipe local SelectTake"
                );
                assert_eq!(
                    state.project.shot(&other_shot_id).unwrap().title,
                    "EXTERNAL_TITLE",
                    "hot-reload must still merge external program's edit"
                );
            }
        }
        let dt_ms = t0.elapsed().as_millis();
        worst_turn_ms = worst_turn_ms.max(dt_ms);
        thread::sleep(Duration::from_millis(25));
    }
    let _ = child.wait();
    state.poll_background_tasks();

    assert!(saw_external_merge, "expected external reload during lock hold");
    assert!(
        worst_turn_ms < 80,
        "window loop retry blocked for {worst_turn_ms} ms (expected non-blocking retry < 80 ms)"
    );

    // Verify BOTH local selection and external title survived on disk!
    let disk = ProjectV4::load(&ws.join(PROJECT_V4_FILENAME)).expect("reload disk");
    assert_eq!(
        disk.shot(&shot_id).unwrap().selected_take_id.as_deref(),
        Some(new_tid.as_str()),
        "local SelectTake must be saved to disk after lock release"
    );
    assert_eq!(
        disk.shot(&other_shot_id).unwrap().title,
        "EXTERNAL_TITLE",
        "external title must also be preserved on disk"
    );
    assert!(
        !state.history.undo_stack.is_empty(),
        "undo stack must remain usable after deferred merge save"
    );

    std::env::remove_var(CONFIG_DIR_ENV);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn p1_3_force_quit_flushes_pending_save_before_closing() {
    let _g = serial_guard();
    let cfg = temp_dir("p1_3_cfg");
    let ws = temp_dir("p1_3_ws");
    std::env::set_var(CONFIG_DIR_ENV, &cfg);

    let (shot_id, _old_tid, new_tid, _other) = setup_sample_with_second_take(&ws);
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    state.apply_action(Action::SelectShot(1));
    state.wait_for_background_jobs();

    let mut child = spawn_flock_holder(&ws, 0.9);
    state.apply_action(Action::SelectTake(new_tid.clone()));
    assert!(state.dirty, "deferred save must keep workspace dirty");

    let should_quit = state.apply_action(Action::ForceQuit);
    assert!(
        should_quit,
        "ForceQuit should wait for 0.9s lock, flush save, and exit cleanly"
    );
    drop(state);
    let _ = child.wait();

    let disk = ProjectV4::load(&ws.join(PROJECT_V4_FILENAME)).expect("reload disk");
    assert_eq!(
        disk.shot(&shot_id).unwrap().selected_take_id.as_deref(),
        Some(new_tid.as_str()),
        "ForceQuit must flush pending SelectTake to disk before closing"
    );

    std::env::remove_var(CONFIG_DIR_ENV);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn p1_4_approve_undo_redo_and_candidate_built_survive_lock_contention() {
    let _g = serial_guard();
    let cfg = temp_dir("p1_4_cfg");
    let ws = temp_dir("p1_4_ws");
    std::env::set_var(CONFIG_DIR_ENV, &cfg);

    let (shot_id, old_tid, new_tid, _other) = setup_sample_with_second_take(&ws);
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    state.apply_action(Action::SelectShot(1));
    state.wait_for_background_jobs();

    // 1. Select new_tid cleanly first
    state.apply_action(Action::SelectTake(new_tid.clone()));
    assert_eq!(
        ProjectV4::load(&ws.join(PROJECT_V4_FILENAME))
            .unwrap()
            .shot(&shot_id)
            .unwrap()
            .selected_take_id
            .as_deref(),
        Some(new_tid.as_str())
    );

    // 2. Undo while another process holds the lock for 0.6s:
    //    must NOT say "Nothing to undo", must revert memory, and persist after lock releases!
    let mut c_undo = spawn_flock_holder(&ws, 0.6);
    state.apply_action(Action::Undo);
    assert!(
        !state.status_line.contains("Nothing to undo"),
        "Undo under lock contention must not falsely say Nothing to undo: {}",
        state.status_line
    );
    assert_eq!(
        state.project.shot(&shot_id).unwrap().selected_take_id.as_deref(),
        Some(old_tid.as_str())
    );
    let _ = c_undo.wait();
    for _ in 0..20 {
        state.poll_background_tasks();
        if !state.dirty {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        ProjectV4::load(&ws.join(PROJECT_V4_FILENAME))
            .unwrap()
            .shot(&shot_id)
            .unwrap()
            .selected_take_id
            .as_deref(),
        Some(old_tid.as_str()),
        "deferred Undo must persist to disk once lock frees"
    );

    // 3. Redo while another process holds lock for 0.6s
    let mut c_redo = spawn_flock_holder(&ws, 0.6);
    state.apply_action(Action::Redo);
    assert!(
        !state.status_line.contains("Nothing to redo"),
        "Redo under lock contention must not falsely say Nothing to redo: {}",
        state.status_line
    );
    assert_eq!(
        state.project.shot(&shot_id).unwrap().selected_take_id.as_deref(),
        Some(new_tid.as_str())
    );
    let _ = c_redo.wait();
    for _ in 0..20 {
        state.poll_background_tasks();
        if !state.dirty {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        ProjectV4::load(&ws.join(PROJECT_V4_FILENAME))
            .unwrap()
            .shot(&shot_id)
            .unwrap()
            .selected_take_id
            .as_deref(),
        Some(new_tid.as_str())
    );

    // 4. Approve while another process holds lock for 0.6s
    let mut c_app = spawn_flock_holder(&ws, 0.6);
    state.apply_action(Action::ApproveSelectedTake);
    assert_eq!(
        state.project.shot(&shot_id).unwrap().approved_take_id.as_deref(),
        Some(new_tid.as_str()),
        "Approve under lock must remain in memory for deferred save"
    );
    let _ = c_app.wait();
    for _ in 0..20 {
        state.poll_background_tasks();
        if !state.dirty {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        ProjectV4::load(&ws.join(PROJECT_V4_FILENAME))
            .unwrap()
            .shot(&shot_id)
            .unwrap()
            .approved_take_id
            .as_deref(),
        Some(new_tid.as_str()),
        "deferred Approve must persist to disk once lock frees"
    );

    // 5. Finished repair (CandidateBuilt) while another process holds lock for 0.8s:
    //    take count must increment and persist, NEVER be discarded!
    let takes_before = state.project.takes.len();
    let dur = state.current_shot().unwrap().duration_frames;
    state.apply_action(Action::PickBeforeAnchor(4));
    state.apply_action(Action::PickAfterAnchor(dur.saturating_sub(4)));
    state.apply_action(Action::GenerateRepairCandidateMock);
    assert!(state.has_active_bg_job());
    // Wait until the worker has finished splicing before polling (without calling poll yet),
    // then hold the workspace lock during CandidateBuilt handling!
    thread::sleep(Duration::from_millis(1200));
    let mut c_rep = spawn_flock_holder(&ws, 0.8);
    let t_wait = Instant::now();
    while state.has_active_bg_job() && t_wait.elapsed() < Duration::from_secs(10) {
        state.poll_background_tasks();
        thread::sleep(Duration::from_millis(30));
    }
    assert!(
        !state.has_active_bg_job(),
        "repair background job should complete"
    );
    assert_eq!(
        state.project.takes.len(),
        takes_before + 1,
        "CandidateBuilt under lock must keep the new repair take in memory (status: {})",
        state.status_line
    );
    let _ = c_rep.wait();
    for _ in 0..25 {
        state.poll_background_tasks();
        if !state.dirty {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let disk_after = ProjectV4::load(&ws.join(PROJECT_V4_FILENAME)).expect("reload disk");
    assert_eq!(
        disk_after.takes.len(),
        takes_before + 1,
        "finished repair take must be persisted to disk once lock frees"
    );

    std::env::remove_var(CONFIG_DIR_ENV);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn p1_5_user_actions_never_hash_all_workspace_media_on_window_thread() {
    let _g = serial_guard();
    let cfg = temp_dir("p1_5_cfg");
    let ws = temp_dir("p1_5_ws");
    std::env::set_var(CONFIG_DIR_ENV, &cfg);

    let (_shot_id, _old_tid, new_tid, _other) = setup_sample_with_second_take(&ws);
    // Add 8 MiB synthetic sheet PNG payload referenced by a sheet so any synchronous
    // compute_change_impact_on_disk() call on the UI thread immediately reads >= 8 MiB!
    let big_rel = "sheets/big_sentinel.bin";
    let big_abs = ws.join(big_rel);
    fs::create_dir_all(big_abs.parent().unwrap()).expect("mkdir sheets");
    fs::write(&big_abs, vec![0xABu8; 8 * 1024 * 1024]).expect("write 8 MiB sentinel");
    let big_sha = vcue_model::sha256_file(&big_abs).expect("hash sentinel");
    let mut proj = ProjectV4::load(&ws.join(PROJECT_V4_FILENAME)).expect("load proj");
    if let Some(sheet) = proj.sheets.first_mut() {
        sheet.views.back = Some(vcue_model::FileRef {
            path: big_rel.to_string(),
            sha256: big_sha,
        });
    }
    proj.save_atomic(&ws.join(PROJECT_V4_FILENAME))
        .expect("save proj");

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    state.apply_action(Action::SelectShot(1));
    state.wait_for_background_jobs();

    let max_allowed_rchar = 4 * 1024 * 1024; // well below the 8 MiB sentinel!
    for (name, action) in [
        ("SelectTake", Action::SelectTake(new_tid)),
        ("Undo", Action::Undo),
        ("Redo", Action::Redo),
        ("ApproveSelectedTake", Action::ApproveSelectedTake),
        ("CycleShotTier", Action::CycleShotTier(1)),
        ("ToggleSheetLock", Action::ToggleSheetLock),
    ] {
        let before = read_thread_rchar_bytes();
        state.apply_action(action);
        let delta = read_thread_rchar_bytes().saturating_sub(before);
        assert!(
            delta < max_allowed_rchar,
            "{name} read {delta} bytes on window thread (synchronous full-workspace impact leak!)"
        );
        // Verify impact recomputation was dispatched to the background worker (not synchronously hashed).
        assert!(
            state.has_pending_async_ui() || name == "ToggleSheetLock",
            "{name} should run change-impact refresh asynchronously off the window thread"
        );
    }

    std::env::remove_var(CONFIG_DIR_ENV);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}
