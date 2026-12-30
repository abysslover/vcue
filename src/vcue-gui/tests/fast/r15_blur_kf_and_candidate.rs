//! Strict `assert!`-enforced R15 P1 Native GUI regression tests (`b2` & `b3`):
//! - `RemoveBlockingKeyframe(i)` remaps by keyframe `path` across `BlurTextInput` 3-way merge
//!   and safely cancels (Korean notice) if the keyframe was removed externally.
//! - `ImportCandidateFromFile(i)` remaps by candidate `PathBuf` across `BlurTextInput` 3-way
//!   merge + `candidate_files` rescan (`drop_bridge_*.mp4` inserted ahead of `m_one.mp4`) and
//!   safely cancels if the candidate file was deleted externally.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::{
    add_2d_keyframe, create_gen09_sample_project, import_take_for_shot, load_v4_workspace,
    remove_2d_keyframe, save_v4_workspace_pair,
};
use vcue_gui::WorkbenchState;
use vcue_gui_primitives::controls::{Action, TextInputTarget};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let dir = base.join(format!("vcue_r15_gui_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp_ws");
    create_gen09_sample_project(&dir).expect("seed gen09 sample");
    dir
}

fn keyframe_paths(ws: &PathBuf) -> Vec<String> {
    let (p, _) = load_v4_workspace(ws).expect("load project");
    p.shots[0]
        .blocking
        .as_ref()
        .map(|b| {
            b.animatic_2d
                .keyframes
                .iter()
                .map(|k| k.path.clone())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn r15_b2_remove_blocking_keyframe_after_external_delete_k1_removes_k2_preserves_k3() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("b2_kf_remap");
    {
        let (mut p, mut h) = load_v4_workspace(&ws).expect("load");
        for name in ["k1", "k2", "k3"] {
            let src = ws.join(format!("{name}.png"));
            fs::copy(ws.join("media/candidates/keyframe_regen_to_cut.png"), &src)
                .expect("copy kf png");
            add_2d_keyframe(&ws, &mut p, &mut h, 0, &src).expect("add 2d keyframe");
        }
        save_v4_workspace_pair(&ws, &p, &h).expect("save seeded keyframes");
    }
    let before = keyframe_paths(&ws);
    assert_eq!(before.len(), 3, "expected 3 seeded keyframes");
    let (k2_path, k3_path) = (before[1].clone(), before[2].clone());

    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    gui.use_null_audio_backend();
    gui.apply_action(Action::SelectShot(0));
    let orig_title = gui.current_shot().expect("shot 0").title.clone();

    // Focus ShotTitle and edit while another window removes k1 (index 0).
    gui.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    gui.apply_action(Action::CommitText(" edited".to_string()));
    {
        let (mut p, mut h) = load_v4_workspace(&ws).expect("ext load");
        remove_2d_keyframe(&mut p, &mut h, 0, 0).expect("ext remove k1");
        save_v4_workspace_pair(&ws, &p, &h).expect("ext save");
    }

    // User clicks remove on k2 (pre-blur index 1). Must delete k2 and keep k3!
    gui.dispatch_click_with_blur_remap(Action::RemoveBlockingKeyframe(1));

    let after = keyframe_paths(&ws);
    assert_eq!(
        after,
        vec![k3_path],
        "k2 ({k2_path}) must be deleted and k3 must survive"
    );
    let (disk, _) = load_v4_workspace(&ws).expect("reload disk");
    assert_eq!(
        disk.shots[0].title,
        format!("{orig_title} edited"),
        "typed title edit must be preserved alongside keyframe removal"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r15_b2_remove_blocking_keyframe_cancels_when_target_already_deleted_externally() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("b2_kf_cancel");
    {
        let (mut p, mut h) = load_v4_workspace(&ws).expect("load");
        for name in ["k1", "k2", "k3"] {
            let src = ws.join(format!("{name}.png"));
            fs::copy(ws.join("media/candidates/keyframe_regen_to_cut.png"), &src)
                .expect("copy kf png");
            add_2d_keyframe(&ws, &mut p, &mut h, 0, &src).expect("add 2d keyframe");
        }
        save_v4_workspace_pair(&ws, &p, &h).expect("save seeded keyframes");
    }
    let before = keyframe_paths(&ws);
    let k3_path = before[2].clone();

    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    gui.use_null_audio_backend();
    gui.apply_action(Action::SelectShot(0));
    gui.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    gui.apply_action(Action::CommitText(" keep".to_string()));

    // Externally delete both k1 and k2 so only k3 remains.
    {
        let (mut p, mut h) = load_v4_workspace(&ws).expect("ext load");
        remove_2d_keyframe(&mut p, &mut h, 0, 0).expect("ext remove k1");
        remove_2d_keyframe(&mut p, &mut h, 0, 0).expect("ext remove k2");
        save_v4_workspace_pair(&ws, &p, &h).expect("ext save");
    }

    // Stale click targeting k2 (index 1) must safely cancel without touching k3.
    let acted = gui.dispatch_click_with_blur_remap(Action::RemoveBlockingKeyframe(1));
    assert!(!acted, "removed keyframe target must cancel safely");
    assert_eq!(
        keyframe_paths(&ws),
        vec![k3_path],
        "k3 MUST NOT be deleted when k2 was already removed externally"
    );
    assert!(
        gui.status_line.contains("삭제") || gui.status_line.contains("취소"),
        "expected Korean cancellation notice, got: {}",
        gui.status_line
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r15_b3_import_candidate_file_after_external_drop_bridge_splices_m_one() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("b3_cand_remap");
    let cand_dir = ws.join("media/candidates");
    for name in ["m_one.mp4", "n_two.mp4"] {
        fs::copy(cand_dir.join("cand_bridge_good_a.mp4"), cand_dir.join(name))
            .expect("copy candidate mp4");
    }

    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    gui.use_null_audio_backend();
    gui.apply_action(Action::SelectShot(0));
    gui.before_anchor_picked = true;
    gui.after_anchor_picked = true;
    let shot_id = gui.current_shot().expect("shot 0").id.clone();

    let want = gui
        .candidate_files
        .iter()
        .position(|p| p.file_name().and_then(|s| s.to_str()) == Some("m_one.mp4"))
        .expect("m_one.mp4 must be scanned");

    // User types repair instruction while CLI repair drops drop_bridge_gen09_a.mp4 and imports a take.
    gui.apply_action(Action::FocusTextInput(TextInputTarget::RepairInstruction));
    gui.apply_action(Action::CommitText(" fix hand".to_string()));

    fs::copy(
        cand_dir.join("cand_bridge_good_a.mp4"),
        cand_dir.join("drop_bridge_gen09_a.mp4"),
    )
    .expect("copy drop_bridge");
    let ext_take_src = ws.join("ext_take_src.mp4");
    fs::copy(ws.join("media/shot1_base.mp4"), &ext_take_src).expect("copy ext take src");
    import_take_for_shot(&ws, &shot_id, &ext_take_src, false).expect("import external take");

    // Click ImportCandidateFromFile(want) (pre-blur index of m_one.mp4).
    gui.dispatch_click_with_blur_remap(Action::ImportCandidateFromFile(want));
    gui.wait_for_background_jobs();

    let rep = gui
        .active_repair_for_shot()
        .expect("repair splice must succeed")
        .clone();
    let cand_take_id = rep
        .candidate_take_ids
        .last()
        .expect("spliced candidate take id")
        .clone();
    let take_json = serde_json::to_string(&gui.project.take(&cand_take_id)).expect("serialize take");
    assert!(
        take_json.contains("m_one.mp4"),
        "expected spliced candidate to come from m_one.mp4, got: {take_json}"
    );
    assert!(
        !take_json.contains("drop_bridge_gen09_a.mp4"),
        "must NOT splice newly dropped drop_bridge_gen09_a.mp4: {take_json}"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r15_b3_import_candidate_file_cancels_when_candidate_deleted_externally() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("b3_cand_cancel");
    let cand_dir = ws.join("media/candidates");
    for name in ["m_one.mp4", "n_two.mp4"] {
        fs::copy(cand_dir.join("cand_bridge_good_a.mp4"), cand_dir.join(name))
            .expect("copy candidate mp4");
    }

    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    gui.use_null_audio_backend();
    gui.apply_action(Action::SelectShot(0));
    gui.before_anchor_picked = true;
    gui.after_anchor_picked = true;
    let shot_id = gui.current_shot().expect("shot 0").id.clone();

    let want = gui
        .candidate_files
        .iter()
        .position(|p| p.file_name().and_then(|s| s.to_str()) == Some("m_one.mp4"))
        .expect("m_one.mp4 scanned");

    gui.apply_action(Action::FocusTextInput(TextInputTarget::RepairInstruction));
    gui.apply_action(Action::CommitText(" cancel me".to_string()));

    // Externally delete m_one.mp4 and import a take so candidate_files rescans on blur merge.
    fs::remove_file(cand_dir.join("m_one.mp4")).expect("delete m_one.mp4");
    let ext_take_src = ws.join("ext_take_src2.mp4");
    fs::copy(ws.join("media/shot1_base.mp4"), &ext_take_src).expect("copy ext take src");
    import_take_for_shot(&ws, &shot_id, &ext_take_src, false).expect("import external take");

    let repairs_before = gui.project.repairs.len();
    let acted = gui.dispatch_click_with_blur_remap(Action::ImportCandidateFromFile(want));
    gui.wait_for_background_jobs();

    assert!(!acted, "deleted candidate file click must cancel safely");
    assert_eq!(
        gui.project.repairs.len(),
        repairs_before,
        "must not splice n_two.mp4 when m_one.mp4 was deleted externally"
    );
    assert!(
        gui.status_line.contains("삭제") || gui.status_line.contains("취소"),
        "expected Korean cancellation notice, got: {}",
        gui.status_line
    );

    let _ = fs::remove_dir_all(&ws);
}
