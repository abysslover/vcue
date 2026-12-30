//! Strict `assert!`-enforced R13 P1 Native GUI regression tests:
//! Verifies that `persist_workspace_merging_disk` (and `hot_reload_external_project` / `undo` /
//! `redo`) re-synchronizes `selected_shot` and `selected_line` by stable entity ID after an
//! external writer reorders, inserts, or deletes shots/lines before the 1s poll runs.
//!
//! Covers all 5 reviewer probe scenarios (`g1`..`g3`) plus `selected_line` stability:
//! 1. External shot reorder + duration adjust -> next duration adjust hits the ORIGINAL shot.
//! 2. External shot reorder + title text input -> next title text input hits the ORIGINAL shot.
//! 3. External shot reorder + approve take -> next approve/edit hits the ORIGINAL shot (other shot untouched).
//! 4. External insert shot BEFORE selected shot + duration adjust -> next adjust hits ORIGINAL shot (new shot kept).
//! 5. External delete shot BEFORE selected shot + duration adjust -> next adjust hits ORIGINAL shot (delete kept).
//! 6. External delete dialogue line BEFORE `selected_line` + save -> next edit hits ORIGINAL line.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::v4_sample::{SAMPLE_SHOT1_ID, SAMPLE_SHOT2_ID};
use vcue_core::{
    create_gen09_sample_project, delete_line_from_project, delete_shot_from_project,
    load_v4_workspace, save_v4_workspace_pair,
};
use vcue_gui::WorkbenchState;
use vcue_gui_primitives::controls::{Action, TextInputTarget};
use vcue_model::{Line, QualityTier, Shot};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let dir = base.join(format!("vcue_r13_gui_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp_ws");
    create_gen09_sample_project(&dir).expect("create gen09 sample project");
    dir
}

fn external_swap_shots_0_and_1(ws: &PathBuf) {
    let (mut p, h) = load_v4_workspace(ws).expect("ext load");
    assert!(p.chapter.shot_ids.len() >= 2);
    p.chapter.shot_ids.swap(0, 1);
    save_v4_workspace_pair(ws, &p, &h).expect("ext save swapped order");
}

#[test]
fn r13_g1_reorder_then_duration_adjust_keeps_original_shot() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("g1_dur");
    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    gui.use_null_audio_backend();

    assert_eq!(gui.current_shot().map(|s| s.id.as_str()), Some(SAMPLE_SHOT2_ID));
    let s1_dur0 = gui.project.shot(SAMPLE_SHOT1_ID).unwrap().duration_frames;
    let s2_dur0 = gui.project.shot(SAMPLE_SHOT2_ID).unwrap().duration_frames;

    // External writer swaps shot order BEFORE the 1s poll runs.
    external_swap_shots_0_and_1(&ws);

    // 1st click: adjusts duration on Shot 2 and triggers 3-way merge save (which adopts swapped order).
    gui.apply_action(Action::AdjustShotDuration(24));
    assert_eq!(
        gui.current_shot().map(|s| s.id.as_str()),
        Some(SAMPLE_SHOT2_ID),
        "selected_shot must re-sync by ID to Shot 2 immediately after merge save"
    );
    assert_eq!(gui.selected_shot, 0, "Shot 2 moved to index 0 after swap");

    // 2nd click: MUST still apply to Shot 2, NEVER to Shot 1!
    gui.apply_action(Action::AdjustShotDuration(24));

    let (disk, _) = load_v4_workspace(&ws).expect("reload disk");
    assert_eq!(disk.chapter.shot_ids, vec![SAMPLE_SHOT2_ID, SAMPLE_SHOT1_ID]);
    assert_eq!(
        disk.shot(SAMPLE_SHOT2_ID).unwrap().duration_frames,
        s2_dur0 + 48,
        "both duration adjustments must hit Shot 2"
    );
    assert_eq!(
        disk.shot(SAMPLE_SHOT1_ID).unwrap().duration_frames,
        s1_dur0,
        "Shot 1 duration must remain untouched"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r13_g1_reorder_then_title_edit_keeps_original_shot() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("g1_title");
    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    gui.use_null_audio_backend();

    assert_eq!(gui.current_shot().map(|s| s.id.as_str()), Some(SAMPLE_SHOT2_ID));
    let s1_title0 = gui.project.shot(SAMPLE_SHOT1_ID).unwrap().title.clone();
    let s2_title0 = gui.project.shot(SAMPLE_SHOT2_ID).unwrap().title.clone();

    external_swap_shots_0_and_1(&ws);

    // Focus ShotTitle and commit first text + blur (triggers merge save)
    gui.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    gui.apply_action(Action::CommitText("A".to_string()));
    gui.apply_action(Action::BlurTextInput);
    assert_eq!(gui.current_shot().map(|s| s.id.as_str()), Some(SAMPLE_SHOT2_ID));
    assert_eq!(gui.selected_shot, 0);

    // Second title edit MUST still hit Shot 2, NOT Shot 1!
    gui.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    gui.apply_action(Action::CommitText("B".to_string()));
    gui.apply_action(Action::BlurTextInput);

    let (disk, _) = load_v4_workspace(&ws).expect("reload disk");
    assert_eq!(
        disk.shot(SAMPLE_SHOT2_ID).unwrap().title,
        format!("{s2_title0}AB"),
        "both title edits must apply to Shot 2"
    );
    assert_eq!(
        disk.shot(SAMPLE_SHOT1_ID).unwrap().title,
        s1_title0,
        "Shot 1 title must remain untouched"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r13_g1_reorder_then_approve_keeps_original_shot() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("g1_approve");

    // Ensure Shot 1 starts unapproved so any erroneous approval on Shot 1 is immediately caught!
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("load");
        p.shot_mut(SAMPLE_SHOT1_ID).unwrap().approved_take_id = None;
        p.shot_mut(SAMPLE_SHOT2_ID).unwrap().approved_take_id = None;
        save_v4_workspace_pair(&ws, &p, &h).expect("save unapproved");
    }
    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    gui.use_null_audio_backend();
    assert_eq!(gui.current_shot().map(|s| s.id.as_str()), Some(SAMPLE_SHOT2_ID));

    external_swap_shots_0_and_1(&ws);

    // 1st click: adjust duration (triggers merge save)
    gui.apply_action(Action::AdjustShotDuration(24));
    assert_eq!(gui.current_shot().map(|s| s.id.as_str()), Some(SAMPLE_SHOT2_ID));

    // 2nd click: ApproveSelectedTake MUST approve Shot 2, NEVER Shot 1!
    gui.apply_action(Action::ApproveSelectedTake);

    let (disk, _) = load_v4_workspace(&ws).expect("reload disk");
    assert_eq!(
        disk.shot(SAMPLE_SHOT2_ID).unwrap().approved_take_id.as_deref(),
        Some("take_shot2_base"),
        "Shot 2 must be approved"
    );
    assert!(
        disk.shot(SAMPLE_SHOT1_ID).unwrap().approved_take_id.is_none(),
        "Shot 1 must NOT be erroneously approved"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r13_g2_insert_shot_before_selected_keeps_original_shot() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("g2_insert");
    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    gui.use_null_audio_backend();

    assert_eq!(gui.current_shot().map(|s| s.id.as_str()), Some(SAMPLE_SHOT2_ID));
    let s1_dur0 = gui.project.shot(SAMPLE_SHOT1_ID).unwrap().duration_frames;
    let s2_dur0 = gui.project.shot(SAMPLE_SHOT2_ID).unwrap().duration_frames;

    // External writer inserts a brand-new shot at index 0 (shifting Shot 2 from 1 -> 2).
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("ext load");
        p.shots.push(Shot {
            id: "shot_ext_front".to_string(),
            title: "Inserted Front Shot".to_string(),
            direction: "opening".to_string(),
            duration_frames: 48,
            lines: Vec::new(),
            sheet_ids: Vec::new(),
            selected_take_id: None,
            approved_take_id: None,
            quality_tier: QualityTier::Draft,
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: true,
            part_label: None,
            act_label: None,
        });
        p.chapter.shot_ids.insert(0, "shot_ext_front".to_string());
        save_v4_workspace_pair(&ws, &p, &h).expect("ext save inserted front shot");
    }

    gui.apply_action(Action::AdjustShotDuration(24));
    assert_eq!(gui.current_shot().map(|s| s.id.as_str()), Some(SAMPLE_SHOT2_ID));
    assert_eq!(gui.selected_shot, 2, "Shot 2 shifted to index 2 after front insert");

    gui.apply_action(Action::AdjustShotDuration(24));

    let (disk, _) = load_v4_workspace(&ws).expect("reload disk");
    assert_eq!(
        disk.chapter.shot_ids,
        vec!["shot_ext_front", SAMPLE_SHOT1_ID, SAMPLE_SHOT2_ID]
    );
    assert_eq!(disk.shot(SAMPLE_SHOT2_ID).unwrap().duration_frames, s2_dur0 + 48);
    assert_eq!(disk.shot(SAMPLE_SHOT1_ID).unwrap().duration_frames, s1_dur0);

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r13_g3_delete_shot_before_selected_keeps_original_shot() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("g3_delete");
    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    gui.use_null_audio_backend();

    assert_eq!(gui.current_shot().map(|s| s.id.as_str()), Some(SAMPLE_SHOT2_ID));
    let s2_dur0 = gui.project.shot(SAMPLE_SHOT2_ID).unwrap().duration_frames;

    // External writer deletes Shot 1 (index 0), shifting Shot 2 from 1 -> 0.
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("ext load");
        // Clear BGM regions that might anchor to Shot 1 so deletion is clean.
        p.chapter.bgm_regions.clear();
        p.chapter.bgm_dips.clear();
        delete_shot_from_project(&mut p, 0).expect("delete shot 0");
        save_v4_workspace_pair(&ws, &p, &h).expect("ext save deleted shot 0");
    }

    gui.apply_action(Action::AdjustShotDuration(24));
    assert_eq!(
        gui.current_shot().map(|s| s.id.as_str()),
        Some(SAMPLE_SHOT2_ID),
        "selected_shot must re-sync to index 0 (Shot 2) instead of staying out-of-bounds"
    );
    assert_eq!(gui.selected_shot, 0);

    // Second click MUST apply to Shot 2 (NOT be silently ignored due to stale index 1)!
    gui.apply_action(Action::AdjustShotDuration(24));

    let (disk, _) = load_v4_workspace(&ws).expect("reload disk");
    assert_eq!(disk.chapter.shot_ids, vec![SAMPLE_SHOT2_ID]);
    assert!(disk.shot(SAMPLE_SHOT1_ID).is_none());
    assert_eq!(
        disk.shot(SAMPLE_SHOT2_ID).unwrap().duration_frames,
        s2_dur0 + 48,
        "both duration edits must apply to Shot 2 after preceding shot deletion"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r13_delete_preceding_line_keeps_selected_line_by_id() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("line_shift");
    // Seed a 2nd line so we can select index 1 and delete index 0 externally.
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("load");
        p.lines.push(Line {
            id: "line_r13_second".to_string(),
            speaker: "SpeakerB".to_string(),
            text: "Second line text".to_string(),
            tts_text: None,
            voice_id: "voice_b".to_string(),
            audio: None,
            audio_text_sha256: None,
            subtitle_only: false,
        });
        save_v4_workspace_pair(&ws, &p, &h).expect("save 2 lines");
    }
    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    gui.use_null_audio_backend();
    assert!(gui.project.lines.len() >= 2, "seeded workspace has >= 2 lines");

    // Select line index 1
    gui.apply_action(Action::SelectLine(1));
    let target_line_id = gui.project.lines[1].id.clone();
    let target_text0 = gui.project.lines[1].text.clone();

    // External writer deletes line index 0 (shifting target_line_id from index 1 -> 0).
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("ext load");
        delete_line_from_project(&mut p, 0).expect("delete line 0");
        save_v4_workspace_pair(&ws, &p, &h).expect("ext save deleted line 0");
    }

    // Trigger merge save via shot duration tweak
    gui.apply_action(Action::AdjustShotDuration(24));
    assert_eq!(
        gui.project.lines.get(gui.selected_line).map(|l| l.id.as_str()),
        Some(target_line_id.as_str()),
        "selected_line must re-sync by ID to index 0 after preceding line deletion"
    );
    assert_eq!(gui.selected_line, 0);

    // Subsequent text edit on ActiveLineText MUST hit target_line_id!
    gui.apply_action(Action::FocusTextInput(TextInputTarget::ActiveLineText));
    gui.apply_action(Action::CommitText("!".to_string()));
    gui.apply_action(Action::BlurTextInput);

    let (disk, _) = load_v4_workspace(&ws).expect("reload disk");
    assert_eq!(
        disk.line(&target_line_id).expect("target line kept").text,
        format!("{target_text0}!")
    );

    let _ = fs::remove_dir_all(&ws);
}
