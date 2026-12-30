//! R43 GUI Undo/Redo regression tests matching all 5 `00076` P1-1 scenarios
//! (`live`, `live3`, `restart`, `restart_plain`, `edit_after`) plus `00076` P2 short quit notice.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use vcue_core::{create_gen09_sample_project, load_v4_workspace, save_v4_workspace_pair};
use vcue_gui::{WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::Action;
use vcue_model::{FileRef, ProjectV4, Take, TakeOrigin, PROJECT_V4_FILENAME};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "vcue_r43_gui_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir ws");
    dir
}

fn seed_workspace_with_alt_take(tag: &str) -> (PathBuf, String, String, String, String) {
    let ws = temp_ws(tag);
    create_gen09_sample_project(&ws).expect("create sample");
    let (mut p, h) = load_v4_workspace(&ws).expect("load sample");
    let s1 = p.chapter.shot_ids[0].clone();
    let s2 = p.chapter.shot_ids[1].clone();
    let s1_orig = p.shot(&s1).unwrap().selected_take_id.clone().unwrap();
    let s1_alt = format!("{s1}_alt_user");
    let src_rel = p.take(&s1_orig).unwrap().video.path.clone();
    let alt_rel = format!("media/{s1_alt}.mp4");
    fs::copy(ws.join(&src_rel), ws.join(&alt_rel)).expect("copy alt mp4");
    let vref = FileRef::from_file(ws.join(&alt_rel), &alt_rel).expect("hash alt mp4");
    p.append_take(Take {
        id: s1_alt.clone(),
        shot_id: s1.clone(),
        origin: TakeOrigin::Imported,
        video: vref,
        in_frame: 0,
        frame_count: 108,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: None,
        first_frame_sha256: None,
    })
    .expect("append alt");
    save_v4_workspace_pair(&ws, &p, &h).expect("save seeded ws");
    (ws, s1, s2, s1_orig, s1_alt)
}

fn queue_register(ws: &Path, shot_id: &str, take_id: &str, select: bool, push_legacy_undo: bool) {
    let (mut p, mut h) = load_v4_workspace(ws).expect("load ws for queue");
    let pre = p.clone();
    let src_rel = p
        .takes
        .iter()
        .find(|t| t.shot_id == shot_id)
        .unwrap_or(&p.takes[0])
        .video
        .path
        .clone();
    let dest_rel = format!("media/{take_id}.mp4");
    fs::copy(ws.join(&src_rel), ws.join(&dest_rel)).expect("copy queue mp4");
    let vref = FileRef::from_file(ws.join(&dest_rel), &dest_rel).expect("hash queue mp4");
    p.append_take(Take {
        id: take_id.to_string(),
        shot_id: shot_id.to_string(),
        origin: TakeOrigin::Generated,
        video: vref,
        in_frame: 0,
        frame_count: 108,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: None,
        first_frame_sha256: None,
    })
    .expect("append queue take");
    if select {
        p.shot_mut(shot_id).unwrap().selected_take_id = Some(take_id.to_string());
    }
    if push_legacy_undo {
        h.push_undo(format!("배치 GPU 생성: {shot_id} ({take_id})"), pre);
    }
    save_v4_workspace_pair(ws, &p, &h).expect("save queue pair");
}

fn open_video_tab(ws: &Path, lang: &str) -> WorkbenchState {
    let mut s = WorkbenchState::load_workspace_with_lang(Some(ws), Some(lang));
    s.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    s.apply_action(Action::SelectShot(0));
    s
}

#[test]
fn gui_undo_redo_live_live3_restart_restart_plain_and_edit_after() {
    let _env_read = crate::common::env_read_guard();
    // 1. live3: choose alt -> legacy queue x3 (with push_undo) -> Undo reverts user choice
    //    on first press while keeping ALL 3 queue takes & s2 selection; Redo restores alt.
    {
        let (ws, s1, s2, s1_orig, s1_alt) = seed_workspace_with_alt_take("live3");
        let mut s = open_video_tab(&ws, "ko");
        let base_takes = s.project.takes.len();
        s.apply_action(Action::SelectTake(s1_alt.clone()));
        for i in 0..3 {
            queue_register(&ws, &s2, &format!("tk_queue_{i}"), true, true);
            assert!(s.poll_external_disk_changes());
        }
        assert_eq!(s.project.takes.len(), base_takes + 3);

        s.apply_action(Action::Undo);
        let disk = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load disk");
        assert_eq!(disk.takes.len(), base_takes + 3, "live3 Undo must keep all 3 queue takes");
        assert_eq!(disk.shot(&s1).unwrap().selected_take_id.as_deref(), Some(s1_orig.as_str()));
        assert_eq!(disk.shot(&s2).unwrap().selected_take_id.as_deref(), Some("tk_queue_2"));

        // Additional Undos must be no-op and never lose takes.
        for _ in 0..3 {
            s.apply_action(Action::Undo);
        }
        let disk2 = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load disk2");
        assert_eq!(disk2.takes.len(), base_takes + 3);
        assert_eq!(disk2.shot(&s2).unwrap().selected_take_id.as_deref(), Some("tk_queue_2"));

        s.apply_action(Action::Redo);
        let disk3 = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load disk3");
        assert_eq!(disk3.takes.len(), base_takes + 3);
        assert_eq!(disk3.shot(&s1).unwrap().selected_take_id.as_deref(), Some(s1_alt.as_str()));
        assert_eq!(disk3.shot(&s2).unwrap().selected_take_id.as_deref(), Some("tk_queue_2"));
        let _ = fs::remove_dir_all(&ws);
    }

    // 2. restart + restart_plain: close GUI -> external queue writes (with & without undo entry)
    //    -> reopen GUI -> Undo & Redo preserve queue takes & selection.
    for (tag, push_undo) in [("restart", true), ("restart_plain", false)] {
        let (ws, s1, s2, s1_orig, s1_alt) = seed_workspace_with_alt_take(tag);
        let base_takes = {
            let mut s = open_video_tab(&ws, "ko");
            let n = s.project.takes.len();
            s.apply_action(Action::SelectTake(s1_alt.clone()));
            s.apply_action(Action::ForceQuit);
            n
        };
        queue_register(&ws, &s2, "tk_queue_0", true, push_undo);

        let mut s = open_video_tab(&ws, "ko");
        s.apply_action(Action::Undo);
        let disk = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load disk");
        assert_eq!(disk.takes.len(), base_takes + 1, "{tag}: Undo must preserve tk_queue_0");
        assert_eq!(disk.shot(&s1).unwrap().selected_take_id.as_deref(), Some(s1_orig.as_str()));
        assert_eq!(disk.shot(&s2).unwrap().selected_take_id.as_deref(), Some("tk_queue_0"));

        s.apply_action(Action::Redo);
        let disk2 = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load disk2");
        assert_eq!(disk2.takes.len(), base_takes + 1, "{tag}: Redo must preserve tk_queue_0");
        assert_eq!(disk2.shot(&s1).unwrap().selected_take_id.as_deref(), Some(s1_alt.as_str()));
        assert_eq!(disk2.shot(&s2).unwrap().selected_take_id.as_deref(), Some("tk_queue_0"));
        let _ = fs::remove_dir_all(&ws);
    }

    // 3. edit_after: queue #0 -> user chooses alt -> queue #1 -> Undo x2 keeps both queue takes!
    {
        let (ws, s1, s2, s1_orig, s1_alt) = seed_workspace_with_alt_take("edit_after");
        let mut s = open_video_tab(&ws, "ko");
        let base_takes = s.project.takes.len();
        queue_register(&ws, &s2, "tk_queue_0", true, true);
        assert!(s.poll_external_disk_changes());
        s.apply_action(Action::SelectTake(s1_alt.clone()));
        queue_register(&ws, &s2, "tk_queue_1", true, true);
        assert!(s.poll_external_disk_changes());

        s.apply_action(Action::Undo);
        s.apply_action(Action::Undo);
        let disk = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load disk");
        assert_eq!(disk.takes.len(), base_takes + 2, "edit_after: both queue takes must survive");
        assert_eq!(disk.shot(&s1).unwrap().selected_take_id.as_deref(), Some(s1_orig.as_str()));
        assert_eq!(disk.shot(&s2).unwrap().selected_take_id.as_deref(), Some("tk_queue_1"));
        let _ = fs::remove_dir_all(&ws);
    }
}

struct OsFlockHolder {
    child: Child,
    release_flag: PathBuf,
}

impl OsFlockHolder {
    fn spawn(ws: &Path) -> Self {
        let work_dir = ws.join("work");
        fs::create_dir_all(&work_dir).expect("mkdir work");
        let lock_path = work_dir.join(".vcue_workspace.lock");
        let ready_flag = work_dir.join("r43_lock_ready");
        let release_flag = work_dir.join("r43_lock_release");
        let _ = fs::remove_file(&ready_flag);
        let _ = fs::remove_file(&release_flag);
        let script = format!(
            "touch '{}' && while [ ! -f '{}' ]; do sleep 0.02; done",
            ready_flag.display(),
            release_flag.display()
        );
        let child = Command::new("flock")
            .arg(&lock_path)
            .arg("sh")
            .arg("-c")
            .arg(script)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn flock");
        let deadline = Instant::now() + Duration::from_secs(3);
        while !ready_flag.is_file() {
            assert!(Instant::now() < deadline, "flock holder did not start");
            thread::sleep(Duration::from_millis(10));
        }
        Self { child, release_flag }
    }
}

impl Drop for OsFlockHolder {
    fn drop(&mut self) {
        let _ = fs::write(&self.release_flag, b"go");
        let _ = self.child.wait();
    }
}

#[test]
fn gui_quit_save_failed_notice_puts_discard_first_and_omits_long_path() {
    let _env_read = crate::common::env_read_guard();
    let (ws, _s1, _s2, _s1_orig, s1_alt) = seed_workspace_with_alt_take("quit_notice");
    let mut s = open_video_tab(&ws, "en");
    let holder = OsFlockHolder::spawn(&ws);

    s.apply_action(Action::SelectTake(s1_alt));
    assert!(s.dirty, "deferred save while lock is held");

    // First Quit attempt must refuse exit and put "Close again to discard" right at the front,
    // without embedding the workspace lock file path.
    let should_exit = s.apply_action(Action::Quit);
    assert!(!should_exit, "first quit must warn before discarding");
    assert!(
        s.status_line.starts_with("Close again to discard"),
        "quit notice must start with discard hint so it never truncates; got: {}",
        s.status_line
    );
    assert!(
        !s.status_line.contains(".vcue_workspace.lock"),
        "quit notice must omit long lock path; got: {}",
        s.status_line
    );
    assert!(
        s.status_line.len() <= 100,
        "quit notice should be compact enough for 1024/1366px width; len={} text={}",
        s.status_line.len(),
        s.status_line
    );

    drop(holder);
    let _ = fs::remove_dir_all(&ws);
}
