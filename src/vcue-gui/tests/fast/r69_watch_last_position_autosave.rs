//! R69 Regression Tests (v0.0.57): Watch Tab Last-Position Auto-Save
//!
//! 1. Watch tab timeline seek, script-row click, frame step, pause, playback end, and tab switch
//!    persist `(selected_shot_id, playhead_frame)` to `vcue_history.json` (coalesced, 0 writes
//!    per playback frame, 0 spurious disk-watch self-reloads), and reopening restores exact shot & frame.
//! 2. Closing via `handle_close_requested` (`ForceQuit`) after moving/playing in Watch tab
//!    (without calling `SelectShot` or pausing) persists the exact last-viewed position and
//!    reopening (both sync and async startup) restores it.
//! 3. Concurrent external CLI updates to `vcue_history.json` (`undo_stack` + externalized
//!    `work/history/snap_*.json`, `redo_stack`, `seam_reviews`, `active_repair_id`, sequence
//!    counters, `source_plan_path`) are strictly preserved (NEVER clobbered) when GUI auto-saves
//!    a Watch position change.
//! 4. `--demo` mode and errored/unloaded workspaces perform zero `vcue_history.json` writes on
//!    Watch scrub, pause, tab switch, and close; read-only workspace close preserves confirmation
//!    and error handling.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use vcue_core::save_v4_workspace_pair;
use vcue_gui::{handle_close_requested, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::Action;
use vcue_model::{
    Chapter, ProjectHistoryV4, ProjectV4, QualityTier, ScriptEntry, Shot, HISTORY_V4_FILENAME,
    PROJECT_V4_FILENAME, SCHEMA_PROJECT_V4,
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let dir = base.join(format!("vcue_r69_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp_ws");
    dir
}

fn seed_watch_workspace(ws: &Path, shot_count: usize, frames_per_shot: u32) -> ProjectV4 {
    let mut shot_ids = Vec::with_capacity(shot_count);
    let mut shots = Vec::with_capacity(shot_count);
    let mut script = Vec::with_capacity(shot_count);
    for i in 0..shot_count {
        let sid = format!("gen09.s{:02}", i + 1);
        shot_ids.push(sid.clone());
        shots.push(Shot {
            id: sid.clone(),
            title: format!("Watch Scene {:02}", i + 1),
            direction: format!("Direction for shot {:02}", i + 1),
            duration_frames: frames_per_shot,
            lines: Vec::new(),
            sheet_ids: Vec::new(),
            selected_take_id: None,
            approved_take_id: None,
            quality_tier: QualityTier::Standard,
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: true,
            part_label: Some("1부".to_string()),
            act_label: Some("Act 1".to_string()),
        });
        script.push(ScriptEntry {
            id: format!("sc_{:02}", i + 1),
            verse: Some(format!("{}", i + 1)),
            speaker: "Narrator".to_string(),
            say: "voice".to_string(),
            shot_id: Some(sid),
            text: format!("Script line {:02}", i + 1),
            part_label: Some("1부".to_string()),
            act_label: Some("Act 1".to_string()),
            adapted: false,
        });
    }
    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch09_r69".to_string(),
            title: "Genesis 9 Watch Auto-Save".to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids,
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script,
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
        lines: Vec::new(),
        shots,
        takes: Vec::new(),
        repairs: Vec::new(),
    };
    let mut hist = ProjectHistoryV4::new();
    hist.selected_shot_id = proj.chapter.shot_ids.first().cloned();
    hist.playhead_frame = 0;
    save_v4_workspace_pair(ws, &proj, &hist).expect("save seeded r69 workspace");
    proj
}

fn load_disk_history(ws: &Path) -> ProjectHistoryV4 {
    ProjectHistoryV4::load(ws.join(HISTORY_V4_FILENAME)).expect("load vcue_history.json")
}

#[test]
fn r69_test1_watch_seek_script_jump_step_and_pause_persist_and_restore() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("watch_nav_persist");
    seed_watch_workspace(&ws, 5, 48);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.use_null_audio_backend();
    assert_eq!(state.active_tab, WorkbenchTab::Main);
    assert!(state.project_loaded && state.load_errors.is_empty());
    assert_eq!(state.current_shot().map(|s| s.id.as_str()), Some("gen09.s01"));
    assert_eq!(state.playhead_frame, 0);

    // 1. Timeline global scrub in 0. Watch -> gen09.s03 / frame 17
    state.apply_action(Action::ScrubGlobalFrame(2 * 48 + 17));
    assert_eq!(state.selected_shot, 2);
    assert_eq!(state.playhead_frame, 17);
    state.flush_background_fsync();
    assert!(
        !state.poll_external_disk_changes(),
        "Watch position auto-save must NOT trigger a spurious disk-watch self-reload"
    );
    let h1 = load_disk_history(&ws);
    assert_eq!(h1.selected_shot_id.as_deref(), Some("gen09.s03"));
    assert_eq!(h1.playhead_frame, 17);

    let reloaded1 = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    assert_eq!(
        reloaded1.current_shot().map(|s| s.id.as_str()),
        Some("gen09.s03")
    );
    assert_eq!(reloaded1.playhead_frame, 17);
    drop(reloaded1);

    // 2. Script-row click in 0. Watch -> gen09.s05 / frame 0
    state.apply_action(Action::JumpToScriptShot(4));
    assert_eq!(state.selected_shot, 4);
    assert_eq!(state.playhead_frame, 0);
    state.flush_background_fsync();
    let h2 = load_disk_history(&ws);
    assert_eq!(h2.selected_shot_id.as_deref(), Some("gen09.s05"));
    assert_eq!(h2.playhead_frame, 0);

    // 3. Frame step -> gen09.s05 / frame 11
    state.apply_action(Action::StepFrame(11));
    assert_eq!(state.selected_shot, 4);
    assert_eq!(state.playhead_frame, 11);
    state.flush_background_fsync();
    let h3 = load_disk_history(&ws);
    assert_eq!(h3.selected_shot_id.as_deref(), Some("gen09.s05"));
    assert_eq!(h3.playhead_frame, 11);

    // 4. Active continuous playback must NOT spam disk at 24fps; pausing MUST persist exact frame!
    state.apply_action(Action::ScrubGlobalFrame(48 + 4)); // gen09.s02 / f4
    state.flush_background_fsync();
    let batches_before_play = state.fsync_completed_batches();
    state.apply_action(Action::TogglePlay);
    assert!(state.playing);
    for _ in 0..30 {
        state.tick_playback(50.0); // 1.5s = 36 frames -> gen09.s02 / f40
    }
    assert!(state.playing);
    assert_eq!(state.selected_shot, 1);
    assert!(state.playhead_frame >= 38);
    state.flush_background_fsync();
    assert_eq!(
        state.fsync_completed_batches(),
        batches_before_play,
        "continuous playback ticks must NOT spam vcue_history.json disk writes at 24fps"
    );
    let h_mid_play = load_disk_history(&ws);
    assert_eq!(
        h_mid_play.playhead_frame, 4,
        "disk position stays at pre-play point until pause/stop/seek/close"
    );

    // Now pause -> immediately queues & persists exact stopped frame!
    let paused_frame = state.playhead_frame;
    state.apply_action(Action::TogglePlay);
    assert!(!state.playing);
    state.flush_background_fsync();
    let h_paused = load_disk_history(&ws);
    assert_eq!(h_paused.selected_shot_id.as_deref(), Some("gen09.s02"));
    assert_eq!(h_paused.playhead_frame, paused_frame);

    let reloaded_paused = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    assert_eq!(
        reloaded_paused.current_shot().map(|s| s.id.as_str()),
        Some("gen09.s02")
    );
    assert_eq!(reloaded_paused.playhead_frame, paused_frame);
    drop(reloaded_paused);

    // 5. Tab switch away from Watch while playing stops and persists exact stopped position
    state.apply_action(Action::TogglePlay);
    for _ in 0..24 {
        state.tick_playback(50.0); // advance into gen09.s03
    }
    assert!(state.playing);
    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    assert!(!state.playing);
    let stopped_shot_id = state.current_shot().map(|s| s.id.clone());
    let stopped_frame = state.playhead_frame;
    state.flush_background_fsync();
    let h_tab = load_disk_history(&ws);
    assert_eq!(h_tab.selected_shot_id, stopped_shot_id);
    assert_eq!(h_tab.playhead_frame, stopped_frame);

    drop(state);
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r69_test2_handle_close_requested_persists_last_viewed_position_without_select_shot() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("close_persists_pos");
    seed_watch_workspace(&ws, 5, 48);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.use_null_audio_backend();
    assert_eq!(state.active_tab, WorkbenchTab::Main);

    // Play forward across shot boundary into gen09.s02 WITHOUT calling SelectShot or pausing!
    state.apply_action(Action::TogglePlay);
    assert!(state.playing);
    for _ in 0..60 {
        state.tick_playback(50.0); // 3.0s = 72 frames -> shot 1 (gen09.s02) frame 24
    }
    assert!(state.playing, "still playing right before window close");
    let expected_shot = state.current_shot().map(|s| s.id.clone()).expect("shot");
    let expected_frame = state.playhead_frame;
    assert_ne!(expected_shot, "gen09.s01", "must have advanced past initial shot");

    // Close window directly via handle_close_requested (Action::ForceQuit)
    let closed = handle_close_requested(&mut state);
    assert!(closed, "handle_close_requested must flush Watch position and allow close");
    drop(state);

    let h_disk = load_disk_history(&ws);
    assert_eq!(h_disk.selected_shot_id.as_deref(), Some(expected_shot.as_str()));
    assert_eq!(h_disk.playhead_frame, expected_frame);

    // Verify sync reload restores exact shot & frame
    let sync_reopened = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    assert_eq!(
        sync_reopened.current_shot().map(|s| s.id.as_str()),
        Some(expected_shot.as_str())
    );
    assert_eq!(sync_reopened.playhead_frame, expected_frame);
    drop(sync_reopened);

    // Verify async non-blocking startup (`new_loading_workspace`) also restores exact shot & frame
    let mut async_reopened = WorkbenchState::new_loading_workspace(Some(&ws), Some("ko"));
    let deadline = Instant::now() + Duration::from_secs(5);
    while (async_reopened.is_startup_loading() || !async_reopened.project_loaded)
        && Instant::now() < deadline
    {
        async_reopened.poll_background_tasks();
        thread::sleep(Duration::from_millis(10));
    }
    assert!(async_reopened.project_loaded);
    assert_eq!(
        async_reopened.current_shot().map(|s| s.id.as_str()),
        Some(expected_shot.as_str())
    );
    assert_eq!(async_reopened.playhead_frame, expected_frame);

    drop(async_reopened);
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r69_test3_concurrent_external_cli_history_is_preserved_not_clobbered() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("concurrent_cli_history");
    let base_proj = seed_watch_workspace(&ws, 5, 48);

    // GUI opens workspace while disk history has empty undo_stack / seam_reviews / active_repair_id
    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    gui.use_null_audio_backend();
    assert_eq!(gui.history.undo_stack.len(), 0);
    assert!(gui.history.seam_reviews.is_empty());
    assert!(gui.history.active_repair_id.is_none());

    // External CLI process updates vcue_history.json on disk with undo_stack (externalized snap),
    // redo_stack, seam_reviews, active_repair_id, sequence counters, and source_plan_path.
    let mut ext_hist = load_disk_history(&ws);
    let mut snap_proj = base_proj.clone();
    snap_proj.chapter.title = "CLI Snapshot Before Edit".to_string();
    ext_hist.push_undo("CLI batch import-take".to_string(), snap_proj.clone());
    let mut redo_proj = base_proj.clone();
    redo_proj.chapter.title = "CLI Redo Snapshot".to_string();
    ext_hist.redo_stack.push(vcue_model::HistoryEntry::new(
        "CLI redo entry",
        redo_proj,
    ));
    ext_hist.mark_before_checked_for_hash("rep_cli_0099", "tk_cli_001", "deadbeef");
    ext_hist.mark_after_checked_for_hash("rep_cli_0099", "tk_cli_001", "deadbeef");
    ext_hist.active_repair_id = Some("rep_cli_0099".to_string());
    ext_hist.next_take_seq = 55;
    ext_hist.next_repair_seq = 12;
    ext_hist.next_asset_seq = 9;
    ext_hist.source_plan_path = Some("plan/gen09_master.md".to_string());
    ext_hist
        .save_atomic(ws.join(HISTORY_V4_FILENAME))
        .expect("external CLI save history");

    let ext_disk_before = load_disk_history(&ws);
    assert_eq!(ext_disk_before.undo_stack.len(), 1);
    let snap_rel = ext_disk_before.undo_stack[0]
        .snapshot_file
        .clone()
        .expect("undo snapshot must be externalized to work/history/snap_*.json");
    assert!(ws.join(&snap_rel).is_file(), "external snapshot file must exist");

    // WITHOUT polling/reloading in GUI, GUI auto-saves Watch position via scrub + close!
    gui.apply_action(Action::ScrubGlobalFrame(3 * 48 + 33)); // gen09.s04 / frame 33
    gui.flush_background_fsync();
    assert!(
        !gui.poll_external_disk_changes(),
        "history-only save must not trigger spurious project reload"
    );
    let after_scrub = load_disk_history(&ws);
    assert_eq!(after_scrub.selected_shot_id.as_deref(), Some("gen09.s04"));
    assert_eq!(after_scrub.playhead_frame, 33);
    assert_eq!(
        after_scrub.undo_stack.len(),
        1,
        "external CLI undo_stack MUST be preserved on Watch scrub auto-save"
    );
    assert_eq!(after_scrub.undo_stack[0].label, "CLI batch import-take");
    assert!(
        ws.join(&snap_rel).is_file(),
        "external CLI work/history/snap_*.json MUST NOT be pruned"
    );
    assert_eq!(
        after_scrub.undo_stack[0]
            .resolve_snapshot(Some(&ws))
            .expect("resolve preserved undo snapshot")
            .chapter
            .title,
        "CLI Snapshot Before Edit"
    );
    assert_eq!(after_scrub.redo_stack.len(), 1);
    assert_eq!(after_scrub.redo_stack[0].label, "CLI redo entry");
    assert!(
        after_scrub
            .seam_progress_for_hash("rep_cli_0099", "tk_cli_001", "deadbeef")
            .both_checked(),
        "external CLI seam_reviews MUST be preserved"
    );
    assert_eq!(after_scrub.active_repair_id.as_deref(), Some("rep_cli_0099"));
    assert_eq!(after_scrub.next_take_seq, 55);
    assert_eq!(after_scrub.next_repair_seq, 12);
    assert_eq!(after_scrub.next_asset_seq, 9);
    assert_eq!(
        after_scrub.source_plan_path.as_deref(),
        Some("plan/gen09_master.md")
    );

    // Also test quit flush after playing forward -> STILL preserves all external CLI history!
    gui.apply_action(Action::TogglePlay);
    for _ in 0..10 {
        gui.tick_playback(50.0);
    }
    let expected_shot = gui.current_shot().map(|s| s.id.clone());
    let expected_frame = gui.playhead_frame;
    assert!(handle_close_requested(&mut gui));
    drop(gui);

    let after_quit = load_disk_history(&ws);
    assert_eq!(after_quit.selected_shot_id, expected_shot);
    assert_eq!(after_quit.playhead_frame, expected_frame);
    assert_eq!(after_quit.undo_stack.len(), 1);
    assert_eq!(after_quit.undo_stack[0].label, "CLI batch import-take");
    assert_eq!(after_quit.redo_stack.len(), 1);
    assert_eq!(after_quit.active_repair_id.as_deref(), Some("rep_cli_0099"));
    assert!(after_quit
        .seam_progress_for_hash("rep_cli_0099", "tk_cli_001", "deadbeef")
        .both_checked());
    assert!(ws.join(&snap_rel).is_file());

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r69_test4_demo_mode_and_errored_workspaces_never_write_history() {
    let _env_read = crate::common::env_read_guard();
    // 1. --demo mode in empty dir: MUST NEVER create vcue_history.json
    let demo_empty = temp_ws("demo_empty");
    let mut demo = WorkbenchState::demo(Some(&demo_empty));
    demo.use_null_audio_backend();
    assert!(demo.is_demo);
    demo.apply_action(Action::ScrubGlobalFrame(20));
    demo.apply_action(Action::StepFrame(5));
    demo.apply_action(Action::TogglePlay);
    for _ in 0..10 {
        demo.tick_playback(50.0);
    }
    demo.apply_action(Action::TogglePlay);
    demo.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    demo.apply_action(Action::SelectTab(WorkbenchTab::Main as usize));
    assert!(handle_close_requested(&mut demo));
    demo.flush_background_fsync();
    drop(demo);
    assert!(
        !demo_empty.join(HISTORY_V4_FILENAME).exists(),
        "--demo mode must NEVER create vcue_history.json"
    );

    // 2. --demo mode in dir with pre-existing vcue_history.json: MUST remain byte-for-byte untouched
    let demo_seeded = temp_ws("demo_seeded");
    let sentinel = b"{\"sentinel\":\"do-not-touch-in-demo\"}\n";
    fs::write(demo_seeded.join(HISTORY_V4_FILENAME), sentinel).expect("write sentinel");
    let mut demo2 = WorkbenchState::demo(Some(&demo_seeded));
    demo2.use_null_audio_backend();
    demo2.apply_action(Action::ScrubGlobalFrame(35));
    demo2.apply_action(Action::TogglePlay);
    demo2.tick_playback(50.0);
    assert!(handle_close_requested(&mut demo2));
    demo2.flush_background_fsync();
    drop(demo2);
    assert_eq!(
        fs::read(demo_seeded.join(HISTORY_V4_FILENAME)).expect("read sentinel"),
        sentinel,
        "--demo mode must NEVER overwrite existing vcue_history.json"
    );

    // 3. Corrupt/unloaded workspace (!project_loaded && !load_errors.is_empty()): MUST NEVER touch history
    let broken_ws = temp_ws("broken_ws");
    fs::write(broken_ws.join(PROJECT_V4_FILENAME), "{corrupt json").expect("write broken proj");
    let broken_sentinel = b"{\"sentinel\":\"do-not-touch-when-corrupt\"}\n";
    fs::write(broken_ws.join(HISTORY_V4_FILENAME), broken_sentinel).expect("write broken hist");
    let mut broken = WorkbenchState::load_workspace_with_lang(Some(&broken_ws), Some("ko"));
    assert!(!broken.project_loaded);
    assert!(!broken.load_errors.is_empty());
    broken.apply_action(Action::ScrubGlobalFrame(10));
    broken.apply_action(Action::StepFrame(1));
    assert!(handle_close_requested(&mut broken));
    broken.flush_background_fsync();
    drop(broken);
    assert_eq!(
        fs::read(broken_ws.join(HISTORY_V4_FILENAME)).expect("read broken sentinel"),
        broken_sentinel,
        "errored/unloaded workspace must NEVER write vcue_history.json"
    );

    // 4. Read-only workspace close error handling: first CloseRequested surfaces save failure
    //    and keeps window open; second CloseRequested confirms exit cleanly.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let ro_ws = temp_ws("readonly_close");
        seed_watch_workspace(&ro_ws, 3, 48);
        let mut ro_state = WorkbenchState::load_workspace_with_lang(Some(&ro_ws), Some("ko"));
        ro_state.use_null_audio_backend();
        fs::set_permissions(&ro_ws, fs::Permissions::from_mode(0o555)).expect("chmod 0555");
        let probe = ro_ws.join(".write_probe");
        let is_unwritable = if fs::write(&probe, b"x").is_ok() {
            let _ = fs::remove_file(&probe);
            false
        } else {
            true
        };
        if is_unwritable {
            ro_state.apply_action(Action::TogglePlay);
            for _ in 0..10 {
                ro_state.tick_playback(50.0);
            }
            let first_close = handle_close_requested(&mut ro_state);
            assert!(
                !first_close,
                "first CloseRequested on unwritable workspace must keep window open with error"
            );
            assert!(ro_state.pending_quit_confirm);
            assert!(ro_state.disk_save_error().is_some());
            let second_close = handle_close_requested(&mut ro_state);
            assert!(
                second_close,
                "second CloseRequested after warning must allow user to force-close"
            );
        }
        let _ = fs::set_permissions(&ro_ws, fs::Permissions::from_mode(0o755));
        let _ = fs::remove_dir_all(&ro_ws);
    }

    let _ = fs::remove_dir_all(&demo_empty);
    let _ = fs::remove_dir_all(&demo_seeded);
    let _ = fs::remove_dir_all(&broken_ws);
}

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
    let ready_flag = ws.join(format!("work/.r69_lock_ready_{tag}"));
    let release_flag = ws.join(format!("work/.r69_lock_release_{tag}"));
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

#[test]
fn r69_test5_inflight_seam_review_lock_busy_coalesces_with_newer_watch_position() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("inflight_seam_coalesce");
    seed_watch_workspace(&ws, 5, 48);

    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    gui.use_null_audio_backend();

    // Hold workspace lock while queueing update_1 (seam_reviews + seam_failed + next_asset_seq)
    // followed immediately by position-only update_2 (ScrubGlobalFrame) while update_1 is in flight!
    let holder = spawn_os_flock_holder(&ws, "coalesce");

    gui.history
        .record_seam_verification_for_hash("rep_001", "tk_001", "sha_abc", false, "psnr=22.1dB");
    gui.history
        .mark_before_checked_for_hash("rep_001", "tk_001", "sha_abc");
    gui.history.next_asset_seq = 7;
    gui.apply_action(Action::SelectShot(1)); // dispatches update_1 into worker (blocks up to 50ms on lock)

    // Immediately queue newer position-only update_2 while update_1 is still waiting on lock
    thread::sleep(Duration::from_millis(10));
    gui.apply_action(Action::ScrubGlobalFrame(3 * 48 + 19)); // gen09.s04 / frame 19

    // Let update_1 hit its 50ms lock timeout and coalesce update_2 into g.deferred
    thread::sleep(Duration::from_millis(80));
    holder.release();

    // Poll until background retry flushes the coalesced update cleanly (no false disk_save_error!)
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        gui.poll_background_tasks();
        gui.flush_background_fsync();
        let disk = load_disk_history(&ws);
        if disk.selected_shot_id.as_deref() == Some("gen09.s04") && disk.playhead_frame == 19 {
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }

    assert!(
        gui.disk_save_error().is_none(),
        "transient lock-busy on Watch/history auto-save must NOT raise disk_save_error: {:?}",
        gui.disk_save_error()
    );
    let final_disk = load_disk_history(&ws);
    assert_eq!(final_disk.selected_shot_id.as_deref(), Some("gen09.s04"));
    assert_eq!(final_disk.playhead_frame, 19);
    let prog = final_disk.seam_progress_for_hash("rep_001", "tk_001", "sha_abc");
    assert!(
        prog.before_checked,
        "deferred update_1 seam_reviews.before_checked MUST survive newer watch_position coalescing"
    );
    assert!(
        prog.seam_failed,
        "deferred update_1 seam_reviews.seam_failed MUST survive monotonic merge"
    );
    assert_eq!(
        final_disk.next_asset_seq, 7,
        "deferred update_1 next_asset_seq MUST survive newer watch_position coalescing"
    );

    drop(gui);
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r69_test6_lock_busy_quit_flush_failure_recovers_and_persists_on_retry_close() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("quit_lock_retry");
    seed_watch_workspace(&ws, 5, 48);

    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    gui.use_null_audio_backend();
    assert_eq!(gui.current_shot().map(|s| s.id.as_str()), Some("gen09.s01"));

    // Hold workspace lock longer than worker timeout + first quit flush timeout (5s)
    let holder = spawn_os_flock_holder(&ws, "quit_retry");

    // Scrub Watch timeline to gen09.s04 / frame 29 (optimistically queued, deferred on 50ms lock timeout)
    gui.apply_action(Action::ScrubGlobalFrame(3 * 48 + 29));
    thread::sleep(Duration::from_millis(90));

    // First CloseRequested hits 5s lock timeout -> must NOT exit and must keep deferred Watch position!
    let first_close = handle_close_requested(&mut gui);
    assert!(
        !first_close,
        "first CloseRequested under held workspace lock must keep window open"
    );
    assert!(gui.pending_quit_confirm);
    assert!(gui.disk_save_error().is_some());

    // Release workspace lock and retry CloseRequested -> MUST persist gen09.s04 / frame 29 and exit!
    holder.release();
    let second_close = handle_close_requested(&mut gui);
    assert!(
        second_close,
        "retry CloseRequested after lock release must persist Watch position and exit cleanly"
    );
    drop(gui);

    let disk = load_disk_history(&ws);
    assert_eq!(
        disk.selected_shot_id.as_deref(),
        Some("gen09.s04"),
        "retry close after lock release MUST persist deferred Watch shot_id"
    );
    assert_eq!(
        disk.playhead_frame, 29,
        "retry close after lock release MUST persist deferred Watch playhead_frame"
    );

    let reopened = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    assert_eq!(
        reopened.current_shot().map(|s| s.id.as_str()),
        Some("gen09.s04")
    );
    assert_eq!(reopened.playhead_frame, 29);

    drop(reopened);
    let _ = fs::remove_dir_all(&ws);
}
