//! R9 P1 Regression Tests: Concurrent External-Take Preservation on Native GUI Save (`h2`, `h3`)
//! and strict preservation of explicit Undo semantics under 3-way disk-aware merge save.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::v4_sample::{SAMPLE_SHOT1_ID, SAMPLE_SHOT2_ID};
use vcue_core::{create_gen09_sample_project, import_take_for_shot, load_v4_workspace};
use vcue_gui::WorkbenchState;
use vcue_gui_primitives::controls::{Action, TextInputTarget};
use vcue_model::{FileRef, Take, TakeOrigin};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let dir = base.join(format!("vcue_r9_gui_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp_ws");
    create_gen09_sample_project(&dir).expect("create gen09 sample project");
    dir
}

fn external_import_take(ws: &Path, shot_id: &str, tag: &str) -> String {
    let src = ws.join(format!("ext_src_{tag}.mp4"));
    fs::copy(ws.join("media/shot1_base.mp4"), &src).expect("copy sample mp4");
    let item = import_take_for_shot(ws, shot_id, &src, false).expect("external import_take");
    let _ = fs::remove_file(&src);
    item.take_id
}

#[test]
fn r9_h2_gui_text_edit_during_paused_reload_preserves_externally_added_take() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("h2_typing");
    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    let orig_text = gui.project.lines[0].text.clone();

    // 1. User focuses dialogue text input and begins typing (1s disk auto-reload is paused).
    gui.apply_action(Action::FocusTextInput(TextInputTarget::ActiveLineText));
    gui.apply_action(Action::CommitText("가".to_string()));

    // 2. While user is typing, an external writer imports a new take for Shot 1 on disk.
    let ext_take_id = external_import_take(&ws, SAMPLE_SHOT1_ID, "h2");
    assert!(
        load_v4_workspace(&ws).expect("load after ext").0.take(&ext_take_id).is_some(),
        "external take must exist on disk before GUI blur"
    );

    // 3. Auto-reload stays paused while actively editing text.
    assert!(
        !gui.poll_external_disk_changes(),
        "disk auto-reload must stay paused while text input is focused"
    );

    // 4. User finishes typing and blurs text input -> GUI saves via 3-way disk-aware merge.
    gui.apply_action(Action::BlurTextInput);

    let expected_text = format!("{orig_text}가");

    // Verify in-memory GUI state has BOTH the user's text edit AND the externally added take.
    assert_eq!(
        gui.project.lines[0].text, expected_text,
        "GUI in-memory line text must keep user's edit"
    );
    assert!(
        gui.project.take(&ext_take_id).is_some(),
        "GUI in-memory project must preserve externally added take '{ext_take_id}'"
    );
    assert_eq!(
        gui.project
            .shot(SAMPLE_SHOT1_ID)
            .and_then(|s| s.selected_take_id.as_deref()),
        Some(ext_take_id.as_str()),
        "GUI in-memory Shot 1 must adopt externally updated selected_take_id"
    );

    // Verify persisted on-disk vcue_project.json has BOTH the edit AND the external take + selection.
    let (disk_proj, disk_hist) = load_v4_workspace(&ws).expect("reload disk workspace");
    assert_eq!(
        disk_proj.lines[0].text, expected_text,
        "on-disk line text must persist user's dialogue edit"
    );
    assert!(
        disk_proj.take(&ext_take_id).is_some(),
        "on-disk project must NOT silently delete externally added take '{ext_take_id}'"
    );
    assert_eq!(
        disk_proj
            .shot(SAMPLE_SHOT1_ID)
            .and_then(|s| s.selected_take_id.as_deref()),
        Some(ext_take_id.as_str()),
        "on-disk Shot 1 must keep externally updated selected_take_id"
    );
    assert!(
        disk_hist.next_take_seq >= 1,
        "history next_take_seq must advance to avoid future ID collisions"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r9_h3_gui_approve_before_poll_preserves_externally_added_take() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("h3_click");
    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));

    // Sample project opens focused on Shot 2 (unapproved).
    assert_eq!(
        gui.current_shot().map(|s| s.id.as_str()),
        Some(SAMPLE_SHOT2_ID),
        "sample workspace should start on Shot 2"
    );
    assert!(
        gui.project
            .shot(SAMPLE_SHOT2_ID)
            .and_then(|s| s.approved_take_id.as_ref())
            .is_none(),
        "Shot 2 should start unapproved"
    );

    // External writer adds a take for Shot 1 BEFORE the 1-second poll ticks.
    let ext_take_id = external_import_take(&ws, SAMPLE_SHOT1_ID, "h3");

    // User immediately clicks ApproveSelectedTake on Shot 2 without calling poll first.
    gui.apply_action(Action::ApproveSelectedTake);

    let (disk_proj, _) = load_v4_workspace(&ws).expect("reload disk workspace");
    assert!(
        disk_proj.take(&ext_take_id).is_some(),
        "on-disk project must preserve externally added take '{ext_take_id}' on immediate GUI approve"
    );
    assert_eq!(
        disk_proj
            .shot(SAMPLE_SHOT1_ID)
            .and_then(|s| s.selected_take_id.as_deref()),
        Some(ext_take_id.as_str()),
        "on-disk Shot 1 must preserve externally updated selected_take_id"
    );
    assert_eq!(
        disk_proj
            .shot(SAMPLE_SHOT2_ID)
            .and_then(|s| s.approved_take_id.as_deref()),
        Some("take_shot2_base"),
        "on-disk Shot 2 must persist user's approval"
    );
    assert!(
        gui.project.take(&ext_take_id).is_some(),
        "in-memory GUI state must also reflect preserved external take"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r9_gui_explicit_undo_still_reverts_user_added_take() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("undo_take");
    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));

    // User adds a new take on Shot 2 through GUI state + undo stack and persists via Save.
    let user_take_id = "tk_user_added_0001".to_string();
    let user_rel = "media/shot2_user.mp4";
    let user_abs = ws.join(user_rel);
    fs::copy(ws.join("media/shot2_base.mp4"), &user_abs).expect("copy shot2 mp4");
    let vref = FileRef::from_file(&user_abs, user_rel).expect("hash user mp4");
    let pre_snapshot = gui.project.clone();
    gui.project
        .append_take(Take {
            id: user_take_id.clone(),
            shot_id: SAMPLE_SHOT2_ID.to_string(),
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
        .expect("append user take");
    if let Some(s2) = gui.project.shot_mut(SAMPLE_SHOT2_ID) {
        s2.selected_take_id = Some(user_take_id.clone());
    }
    gui.history
        .push_undo("Add user take on Shot 2", pre_snapshot);
    gui.history.tag_last_undo_created_media(&gui.project);
    gui.dirty = true;
    gui.apply_action(Action::SaveTimeline);

    assert!(
        load_v4_workspace(&ws).expect("load saved").0.take(&user_take_id).is_some(),
        "user take must be persisted before Undo"
    );

    // Even when an external writer adds a DIFFERENT take on Shot 1 right before Undo,
    // Undo reverts the user's own added take while preserving the externally added take!
    let ext_take_id = external_import_take(&ws, SAMPLE_SHOT1_ID, "undo_concurrent");

    gui.apply_action(Action::Undo);

    let (disk_proj, _) = load_v4_workspace(&ws).expect("reload after undo");
    assert!(
        disk_proj.take(&user_take_id).is_none(),
        "explicit Undo must revert user-added take '{user_take_id}' on disk"
    );
    assert!(
        gui.project.take(&user_take_id).is_none(),
        "explicit Undo must revert user-added take '{user_take_id}' in GUI memory"
    );
    assert_eq!(
        disk_proj
            .shot(SAMPLE_SHOT2_ID)
            .and_then(|s| s.selected_take_id.as_deref()),
        Some("take_shot2_base"),
        "Shot 2 selected_take_id must revert to take_shot2_base after Undo"
    );
    assert!(
        disk_proj.take(&ext_take_id).is_some(),
        "concurrently externally added take '{ext_take_id}' on Shot 1 must still survive Undo"
    );

    let _ = fs::remove_dir_all(&ws);
}
