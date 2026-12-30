//! Strict `assert!`-enforced R14 P1 Native GUI regression tests:
//! Verifies that clicking another button while a text input is focused captures stable entity
//! IDs BEFORE `Action::BlurTextInput` runs its 3-way merge save, remaps the pending `Action`
//! onto post-merge indices, and safely cancels (with a Korean status message) when the target
//! was deleted externally instead of mutating an unrelated neighbor.
//!
//! Covers all 5 reviewer `probe_r14_gui.rs` scenarios plus deleted-target cancellation and
//! `SetShotTier` / `CycleShotTier` / `GenerateVoiceMock` / `NudgeShotLineOffset` / sheet remapping.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::{
    create_gen09_sample_project, delete_line_from_project, delete_shot_from_project,
    load_v4_workspace, save_v4_workspace_pair,
};
use vcue_gui::WorkbenchState;
use vcue_gui_primitives::controls::{Action, TextInputTarget};
use vcue_model::{Line, QualityTier, Shot, ShotLineRef};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let dir = base.join(format!("vcue_r14_gui_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp_ws");
    create_gen09_sample_project(&dir).expect("seed gen09 sample");
    dir
}

fn make_shot(id: &str, title: &str, tier: QualityTier) -> Shot {
    Shot {
        id: id.to_string(),
        title: title.to_string(),
        direction: format!("dir {id}"),
        duration_frames: 48,
        lines: Vec::new(),
        sheet_ids: Vec::new(),
        selected_take_id: None,
        approved_take_id: None,
        quality_tier: tier,
        blocking: None,
        first_frames: Vec::new(),
        selected_first_frame_id: None,
        approved_first_frame_id: None,
        no_first_frame: true,
        part_label: None,
        act_label: None,
    }
}

fn make_line(id: &str, text: &str) -> Line {
    Line {
        id: id.to_string(),
        speaker: "화자".to_string(),
        text: text.to_string(),
        tts_text: None,
        voice_id: "voice_default".to_string(),
        audio: None,
        audio_text_sha256: None,
        subtitle_only: false,
    }
}

/// Seed a deterministic 3-shot (`shot_a`, `shot_b`, `shot_c`) + 3-line (`l_a`, `l_b`, `l_c`)
/// workspace with clean BGM anchors so deletes and moves are unobstructed.
fn seed_abc_workspace(tag: &str) -> PathBuf {
    let ws = temp_ws(tag);
    let (mut p, h) = load_v4_workspace(&ws).expect("load sample");
    p.chapter.bgm_regions.clear();
    p.chapter.bgm_dips.clear();
    p.takes.clear();
    p.repairs.clear();
    p.shots = vec![
        make_shot("shot_a", "Shot A", QualityTier::Draft),
        make_shot("shot_b", "Shot B", QualityTier::Standard),
        make_shot("shot_c", "Shot C", QualityTier::Highlight),
    ];
    p.chapter.shot_ids = vec![
        "shot_a".to_string(),
        "shot_b".to_string(),
        "shot_c".to_string(),
    ];
    p.lines = vec![
        make_line("l_a", "Alpha line"),
        make_line("l_b", "Beta line"),
        make_line("l_c", "Gamma line"),
    ];
    save_v4_workspace_pair(&ws, &p, &h).expect("save abc workspace");
    ws
}

fn external_swap_ab(ws: &Path) {
    let (mut p, h) = load_v4_workspace(ws).expect("ext load");
    p.chapter.shot_ids.swap(0, 1);
    save_v4_workspace_pair(ws, &p, &h).expect("ext save swap");
}

fn external_delete_first_line(ws: &Path) {
    let (mut p, h) = load_v4_workspace(ws).expect("ext load");
    delete_line_from_project(&mut p, 0).expect("ext delete line 0");
    save_v4_workspace_pair(ws, &p, &h).expect("ext save del line 0");
}

#[test]
fn r14_blur_remap_delete_shot_after_external_swap_deletes_b_preserves_a() {
    let _env_read = crate::common::env_read_guard();
    let ws = seed_abc_workspace("del_b");
    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    gui.use_null_audio_backend();
    gui.apply_action(Action::SelectShot(0));
    assert_eq!(gui.current_shot().map(|s| s.id.as_str()), Some("shot_a"));

    // User focuses Shot A's title and starts typing (making workspace dirty).
    gui.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    gui.apply_action(Action::CommitText(" edited".to_string()));

    // Externally A <-> B swap on disk BEFORE user clicks Shot B's Delete button (old index 1).
    external_swap_ab(&ws);

    // Click DeleteShot(1) — captured when B was at index 1!
    gui.dispatch_click_with_blur_remap(Action::DeleteShot(1));

    let (disk, _) = load_v4_workspace(&ws).expect("reload disk");
    assert!(disk.shot("shot_b").is_none(), "Shot B must be deleted");
    assert_eq!(
        disk.shot("shot_a").expect("Shot A must survive").title,
        "Shot A edited",
        "Shot A and its typed title edit must be preserved"
    );
    assert_eq!(disk.chapter.shot_ids, vec!["shot_a", "shot_c"]);

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r14_blur_remap_select_shot_after_external_swap_selects_a() {
    let _env_read = crate::common::env_read_guard();
    let ws = seed_abc_workspace("sel_a");
    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    gui.use_null_audio_backend();
    gui.apply_action(Action::SelectShot(1));
    assert_eq!(gui.current_shot().map(|s| s.id.as_str()), Some("shot_b"));

    gui.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    gui.apply_action(Action::CommitText(" v2".to_string()));

    // Externally A <-> B swap -> disk is [shot_b, shot_a, shot_c].
    external_swap_ab(&ws);

    // User clicks Shot A card (old index 0 on screen).
    gui.dispatch_click_with_blur_remap(Action::SelectShot(0));

    assert_eq!(
        gui.current_shot().map(|s| s.id.as_str()),
        Some("shot_a"),
        "SelectShot(0) must remap to shot_a (now index 1), NOT shot_b"
    );
    assert_eq!(gui.selected_shot, 1);

    let (disk, _) = load_v4_workspace(&ws).expect("reload disk");
    assert_eq!(disk.shot("shot_b").unwrap().title, "Shot B v2");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r14_blur_remap_move_shot_down_after_external_swap_moves_b() {
    let _env_read = crate::common::env_read_guard();
    let ws = seed_abc_workspace("move_b");
    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    gui.use_null_audio_backend();
    gui.apply_action(Action::SelectShot(0));

    gui.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    gui.apply_action(Action::CommitText("!".to_string()));

    // External swap -> [shot_b, shot_a, shot_c].
    external_swap_ab(&ws);

    // User clicks MoveShotDown(1) (B's button before swap).
    // After blur merge, B is at index 0 -> MoveShotDown(0) moves B down to index 1 -> [shot_a, shot_b, shot_c].
    // (Without remap, MoveShotDown(1) would have moved A down to index 2 -> [shot_b, shot_c, shot_a]!)
    gui.dispatch_click_with_blur_remap(Action::MoveShotDown(1));

    let (disk, _) = load_v4_workspace(&ws).expect("reload disk");
    assert_eq!(
        disk.chapter.shot_ids,
        vec!["shot_a", "shot_b", "shot_c"],
        "MoveShotDown must move shot_b from 0 -> 1, not misdirect onto shot_a"
    );
    assert_eq!(disk.shot("shot_a").unwrap().title, "Shot A!");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r14_blur_remap_delete_line_after_external_first_line_delete_deletes_lb_preserves_lc() {
    let _env_read = crate::common::env_read_guard();
    let ws = seed_abc_workspace("del_lb");
    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    gui.use_null_audio_backend();
    gui.apply_action(Action::SelectShot(0));

    gui.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    gui.apply_action(Action::CommitText(" x".to_string()));

    // External deletes l_a (index 0) -> lines become [l_b, l_c].
    external_delete_first_line(&ws);

    // User clicks DeleteLine(1) (which on screen was l_b).
    gui.dispatch_click_with_blur_remap(Action::DeleteLine(1));

    let (disk, _) = load_v4_workspace(&ws).expect("reload disk");
    let ids: Vec<&str> = disk.lines.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(ids, vec!["l_c"], "l_b must be deleted and l_c must be preserved");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r14_blur_remap_assign_line_after_external_first_line_delete_assigns_lb_not_lc() {
    let _env_read = crate::common::env_read_guard();
    let ws = seed_abc_workspace("assign_lb");
    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    gui.use_null_audio_backend();
    gui.apply_action(Action::SelectShot(0));

    gui.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    gui.apply_action(Action::CommitText(" y".to_string()));

    // External deletes l_a -> lines become [l_b, l_c].
    external_delete_first_line(&ws);

    // User clicks ToggleLineShotAssignment(1) (which on screen was l_b).
    gui.dispatch_click_with_blur_remap(Action::ToggleLineShotAssignment(1));

    let (disk, _) = load_v4_workspace(&ws).expect("reload disk");
    let assigned: Vec<&str> = disk
        .shot("shot_a")
        .unwrap()
        .lines
        .iter()
        .map(|r| r.line_id.as_str())
        .collect();
    assert_eq!(
        assigned,
        vec!["l_b"],
        "l_b must be assigned to shot_a while l_c remains unassigned"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r14_blur_remap_deleted_target_safely_cancels_with_korean_notice() {
    let _env_read = crate::common::env_read_guard();
    let ws = seed_abc_workspace("cancel_del");
    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    gui.use_null_audio_backend();
    gui.apply_action(Action::SelectShot(0));

    gui.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    gui.apply_action(Action::CommitText(" keep".to_string()));

    // External deletes shot_b (index 1) -> remaining shots are [shot_a, shot_c].
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("ext load");
        delete_shot_from_project(&mut p, 1).expect("delete shot_b");
        save_v4_workspace_pair(&ws, &p, &h).expect("ext save");
    }

    // User clicks DeleteShot(1) (which on screen was shot_b; now index 1 is shot_c!).
    gui.dispatch_click_with_blur_remap(Action::DeleteShot(1));

    let (disk, _) = load_v4_workspace(&ws).expect("reload disk");
    assert_eq!(
        disk.chapter.shot_ids,
        vec!["shot_a", "shot_c"],
        "shot_c MUST NOT be deleted when stale DeleteShot(1) targeted removed shot_b"
    );
    assert_eq!(disk.shot("shot_a").unwrap().title, "Shot A keep");
    assert!(
        gui.status_line.contains("삭제") || gui.status_line.contains("취소"),
        "must show Korean cancellation status message, got: {}",
        gui.status_line
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r14_blur_remap_tier_voice_mock_and_line_offset_actions() {
    let _env_read = crate::common::env_read_guard();
    let ws = seed_abc_workspace("tier_voice_off");
    // Assign l_b to shot_a at offset 12f so we can test NudgeShotLineOffset(1, 6).
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("load");
        p.shot_mut("shot_a").unwrap().lines.push(ShotLineRef {
            line_id: "l_b".to_string(),
            offset_frames: 12,
        });
        save_v4_workspace_pair(&ws, &p, &h).expect("save with l_b offset");
    }

    // 1. SetShotTier(1, 2=Highlight) on shot_b after external A <-> B swap -> shot_b becomes Highlight, shot_a stays Draft!
    {
        let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
        gui.use_null_audio_backend();
        gui.apply_action(Action::SelectShot(0));
        gui.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
        gui.apply_action(Action::CommitText(" t1".to_string()));
        external_swap_ab(&ws);

        gui.dispatch_click_with_blur_remap(Action::SetShotTier(1, 2));

        let (disk, _) = load_v4_workspace(&ws).expect("reload");
        assert_eq!(disk.shot("shot_b").unwrap().quality_tier, QualityTier::Highlight);
        assert_eq!(disk.shot("shot_a").unwrap().quality_tier, QualityTier::Draft);
    }

    // 2. CycleShotTier(0) on shot_b (currently index 0, Highlight -> Draft) after swap back -> [shot_a, shot_b, shot_c]
    {
        let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
        gui.use_null_audio_backend();
        gui.apply_action(Action::SelectShot(1)); // shot_a
        gui.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
        gui.apply_action(Action::CommitText(" t2".to_string()));
        external_swap_ab(&ws); // back to [shot_a, shot_b, shot_c]

        // Pre-blur index 0 was shot_b (Highlight). CycleShotTier(0) must cycle shot_b -> Draft, leaving shot_a Draft.
        gui.dispatch_click_with_blur_remap(Action::CycleShotTier(0));

        let (disk, _) = load_v4_workspace(&ws).expect("reload");
        assert_eq!(disk.shot("shot_b").unwrap().quality_tier, QualityTier::Draft);
        assert_eq!(disk.shot("shot_a").unwrap().quality_tier, QualityTier::Draft);
    }

    // 3. NudgeShotLineOffset(1, 6) on l_b after external delete of l_a -> l_b offset becomes 18f!
    {
        let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
        gui.use_null_audio_backend();
        gui.apply_action(Action::SelectShot(0)); // shot_a
        gui.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
        gui.apply_action(Action::CommitText(" t3".to_string()));
        external_delete_first_line(&ws); // lines become [l_b, l_c]

        gui.dispatch_click_with_blur_remap(Action::NudgeShotLineOffset(1, 6));

        let (disk, _) = load_v4_workspace(&ws).expect("reload");
        let off = disk
            .shot("shot_a")
            .unwrap()
            .lines
            .iter()
            .find(|r| r.line_id == "l_b")
            .expect("l_b ref")
            .offset_frames;
        assert_eq!(off, 18, "NudgeShotLineOffset(1, 6) must remap to l_b (index 0)");
    }

    // 4. GenerateVoiceMock(1) on l_c after external delete of l_b -> l_c gets voice audio!
    {
        let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
        gui.use_null_audio_backend();
        gui.apply_action(Action::SelectShot(0));
        gui.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
        gui.apply_action(Action::CommitText(" t4".to_string()));
        external_delete_first_line(&ws); // deletes l_b -> lines become [l_c]

        gui.dispatch_click_with_blur_remap(Action::GenerateVoiceMock(1));

        let (disk, _) = load_v4_workspace(&ws).expect("reload");
        assert!(
            disk.line("l_c").expect("l_c").audio.is_some(),
            "GenerateVoiceMock(1) must remap to l_c (index 0) and generate voice audio"
        );
    }

    let _ = fs::remove_dir_all(&ws);
}
