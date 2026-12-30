//! Strict `assert!`-enforced R16 P1/P2 Native GUI regression tests:
//! 1. `c1_dup`: Adding blocking characters after deleting an earlier `char_N` picks the smallest
//!    unused `char_N` so GUI NEVER creates duplicate `character_id`s (e.g. two `char_6` entries).
//! 2. Legacy duplicate `character_id` blur-remap: `RemoveBlockingChar(idx)` remaps by
//!    `(character_id, occ_index, occ_count)` so P2 is removed (preserving P1) even after unrelated
//!    characters shift indices, and safely cancels with Korean notice if the duplicate count changes.
//! 3. Suffixed sheet IDs (e.g. `sheet_shem_era1_2`) fall back cleanly to the base sheet display name.

use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::{create_gen09_sample_project, load_v4_workspace, save_v4_workspace_pair};
use vcue_gui::{lookup_blocking_sheet_name, WorkbenchState};
use vcue_gui_primitives::controls::{Action, TextInputTarget};
use vcue_model::{CharacterPlacement, GuidanceMode, PosePreset, ShotBlocking};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let dir = base.join(format!("vcue_r16_gui_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp_ws");
    create_gen09_sample_project(&dir).expect("seed gen09 sample");
    dir
}

fn make_char(id: &str, label: &str) -> CharacterPlacement {
    CharacterPlacement {
        character_id: id.to_string(),
        label: label.to_string(),
        start_pose: PosePreset::Standing,
        end_pose: PosePreset::Standing,
        ..CharacterPlacement::default()
    }
}

#[test]
fn r16_c1_dup_gui_add_blocking_char_never_generates_duplicate_ids() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("c1_dup");
    // Ensure exactly 2 sheets and start shot 0 with empty blocking characters.
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("load");
        p.sheets.truncate(2);
        let sid = p.chapter.shot_ids[0].clone();
        p.shot_mut(&sid).unwrap().sheet_ids.clear();
        p.shot_mut(&sid).unwrap().blocking = Some(ShotBlocking {
            mode: GuidanceMode::Stage3D,
            characters: Vec::new(),
            ..ShotBlocking::default()
        });
        save_v4_workspace_pair(&ws, &p, &h).expect("save 2-sheet project");
    }

    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    gui.use_null_audio_backend();
    gui.apply_action(Action::SelectShot(0));

    // Add 6 characters (2 sheets + 4 custom char_N).
    for _ in 0..6 {
        gui.apply_action(Action::AddBlockingChar);
    }
    // Remove the first custom char (index 2) and add two more characters.
    gui.apply_action(Action::RemoveBlockingChar(2));
    gui.apply_action(Action::AddBlockingChar);
    gui.apply_action(Action::AddBlockingChar);

    let (disk, _) = load_v4_workspace(&ws).expect("reload disk");
    let sid = &disk.chapter.shot_ids[0];
    let chars = &disk.shot(sid).unwrap().blocking.as_ref().unwrap().characters;
    let ids: Vec<&str> = chars.iter().map(|c| c.character_id.as_str()).collect();
    let unique: HashSet<&str> = ids.iter().copied().collect();
    assert_eq!(
        unique.len(),
        ids.len(),
        "GUI AddBlockingChar must NEVER generate duplicate character_ids: {ids:?}"
    );
    assert_eq!(ids.len(), 7);

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r16_duplicate_char_id_blur_remap_removes_only_p2_and_cancels_when_count_changes() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("dup_remap");
    let shot_id = {
        let (mut p, h) = load_v4_workspace(&ws).expect("load");
        let sid = p.chapter.shot_ids[0].clone();
        p.shot_mut(&sid).unwrap().blocking = Some(ShotBlocking {
            mode: GuidanceMode::Stage3D,
            characters: vec![
                make_char("other_0", "Other"),
                make_char("dup_hero", "P1"),
                make_char("dup_hero", "P2"),
            ],
            ..ShotBlocking::default()
        });
        save_v4_workspace_pair(&ws, &p, &h).expect("save legacy duplicate blocking");
        sid
    };

    // Part A: External deletes unrelated "other_0" -> indices shift, count of "dup_hero" stays 2.
    // Clicking RemoveBlockingChar(2) (which was P2) must remap to index 1 (P2) and keep P1!
    {
        let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
        gui.use_null_audio_backend();
        gui.apply_action(Action::SelectShot(0));
        gui.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
        gui.apply_action(Action::CommitText(" A".to_string()));

        {
            let (mut p, h) = load_v4_workspace(&ws).expect("ext load");
            p.shot_mut(&shot_id)
                .unwrap()
                .blocking
                .as_mut()
                .unwrap()
                .characters
                .remove(0);
            save_v4_workspace_pair(&ws, &p, &h).expect("ext remove other_0");
        }

        gui.dispatch_click_with_blur_remap(Action::RemoveBlockingChar(2));

        let (disk, _) = load_v4_workspace(&ws).expect("reload after P2 removal");
        let labels: Vec<&str> = disk
            .shot(&shot_id)
            .unwrap()
            .blocking
            .as_ref()
            .unwrap()
            .characters
            .iter()
            .map(|c| c.label.as_str())
            .collect();
        assert_eq!(labels, vec!["P1"], "only P2 must be removed and P1 must survive");
    }

    // Part B: Re-seed [P1, P2]. External removes P1 (count changes 2 -> 1).
    // Stale click RemoveBlockingChar(1) (P2) must safely cancel with Korean notice!
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("reload");
        p.shot_mut(&shot_id)
            .unwrap()
            .blocking
            .as_mut()
            .unwrap()
            .characters = vec![make_char("dup_hero", "P1"), make_char("dup_hero", "P2")];
        save_v4_workspace_pair(&ws, &p, &h).expect("re-seed P1/P2");
    }
    {
        let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
        gui.use_null_audio_backend();
        gui.apply_action(Action::SelectShot(0));
        gui.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
        gui.apply_action(Action::CommitText(" B".to_string()));

        {
            let (mut p, h) = load_v4_workspace(&ws).expect("ext load");
            p.shot_mut(&shot_id)
                .unwrap()
                .blocking
                .as_mut()
                .unwrap()
                .characters
                .remove(0); // deletes P1 -> only P2 remains
            save_v4_workspace_pair(&ws, &p, &h).expect("ext remove P1");
        }

        let acted = gui.dispatch_click_with_blur_remap(Action::RemoveBlockingChar(1));
        assert!(!acted, "duplicate count change must cancel safely instead of guessing");
        assert!(
            gui.status_line.contains("삭제") || gui.status_line.contains("취소"),
            "expected Korean cancel notice, got: {}",
            gui.status_line
        );
        let (disk, _) = load_v4_workspace(&ws).expect("reload after cancel");
        let labels: Vec<&str> = disk
            .shot(&shot_id)
            .unwrap()
            .blocking
            .as_ref()
            .unwrap()
            .characters
            .iter()
            .map(|c| c.label.as_str())
            .collect();
        assert_eq!(labels, vec!["P2"], "surviving P2 must not be deleted on count mismatch");
    }

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r16_suffixed_sheet_char_id_resolves_base_sheet_name() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("sheet_suffix");
    let (project, _) = load_v4_workspace(&ws).expect("load project");
    let base_sheet = &project.sheets[0];
    let suffixed = format!("{}_2", base_sheet.id);
    assert_eq!(
        lookup_blocking_sheet_name(&project, &base_sheet.id),
        base_sheet.character_id.as_str()
    );
    assert_eq!(
        lookup_blocking_sheet_name(&project, &suffixed),
        base_sheet.character_id.as_str(),
        "_2 suffixed char_id must resolve to base sheet character name"
    );
    assert_eq!(
        lookup_blocking_sheet_name(&project, "custom_nonexistent_9"),
        "custom_nonexistent_9"
    );

    let _ = fs::remove_dir_all(&ws);
}
