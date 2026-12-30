//! R45 GUI text-input blur/save regression tests (`0.0.16` P1):
//! - Switching focus from ANY editable project text field (`ShotTitle`, `ShotPrompt`,
//!   `ActiveLineText`, `LineSpeaker`, `CharacterName`) via `Tab` (to `RemarkInput`) OR via
//!   mouse click to another text field blurs & persists the previous edit to `vcue_project.json`.
//! - While unsaved text edits exist, `auto_saved_note` must NOT falsely display "Auto-saved".
//! - Closing the window (`handle_close_requested` / `ForceQuit`) while mid-typing persists
//!   the dirty edit to `vcue_project.json` on disk.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::create_gen09_sample_project;
use vcue_gui::{handle_close_requested, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::{Action, TextInputTarget};
use vcue_model::{ProjectV4, PROJECT_V4_FILENAME};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "vcue_r45_text_blur_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir ws");
    dir
}

#[test]
fn tab_and_mouse_focus_switch_persist_all_project_text_fields_to_disk() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("tab_and_click");
    create_gen09_sample_project(&ws).expect("create sample");
    let proj_path = ws.join(PROJECT_V4_FILENAME);

    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    s.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    s.apply_action(Action::SelectShot(0));
    let s0_id = s.current_shot().unwrap().id.clone();
    let l0_id = s.project.lines[0].id.clone();
    let c0_id = s.project.sheets[0].id.clone();

    // 1. ShotTitle -> type "ZQG" -> Tab (FocusTextInput(RemarkInput)) -> must persist to disk!
    s.dispatch_click_with_blur_remap(Action::FocusTextInput(TextInputTarget::ShotTitle));
    s.apply_action(Action::CommitText("ZQG".to_string()));
    assert!(s.dirty, "ShotTitle edit must set dirty=true");
    assert_ne!(
        s.auto_saved_note, "Auto-saved",
        "must NOT claim Auto-saved while ShotTitle edit is unsaved"
    );
    s.dispatch_click_with_blur_remap(Action::FocusTextInput(TextInputTarget::RemarkInput));
    assert!(!s.dirty, "Tab to RemarkInput must save ShotTitle and clear dirty");
    assert_eq!(s.focused_text_input, Some(TextInputTarget::RemarkInput));
    let d1 = ProjectV4::load(&proj_path).expect("load d1");
    assert!(
        d1.shot(&s0_id).unwrap().title.ends_with("ZQG"),
        "ShotTitle edit missing on disk after Tab: {}",
        d1.shot(&s0_id).unwrap().title
    );

    // 2. ShotPrompt -> type " _PROMPT_CLICK" -> mouse click directly onto ShotTitle -> must persist!
    s.dispatch_click_with_blur_remap(Action::FocusTextInput(TextInputTarget::ShotPrompt));
    s.apply_action(Action::CommitText(" _PROMPT_CLICK".to_string()));
    assert!(s.dirty);
    assert_ne!(s.auto_saved_note, "Auto-saved");
    s.dispatch_click_with_blur_remap(Action::FocusTextInput(TextInputTarget::ShotTitle));
    assert!(!s.dirty, "clicking another text field must save ShotPrompt");
    let d2 = ProjectV4::load(&proj_path).expect("load d2");
    assert!(
        d2.shot(&s0_id).unwrap().direction.ends_with("_PROMPT_CLICK"),
        "ShotPrompt edit missing on disk after click switch: {}",
        d2.shot(&s0_id).unwrap().direction
    );

    // 3. ActiveLineText -> type " _LINE_TAB" -> direct apply_action(FocusTextInput(LineSpeaker)) -> persists!
    s.apply_action(Action::SelectLine(0));
    s.dispatch_click_with_blur_remap(Action::FocusTextInput(TextInputTarget::ActiveLineText));
    s.apply_action(Action::CommitText(" _LINE_TAB".to_string()));
    assert!(s.dirty);
    assert_ne!(s.auto_saved_note, "Auto-saved");
    s.apply_action(Action::FocusTextInput(TextInputTarget::LineSpeaker));
    assert!(!s.dirty, "direct FocusTextInput switch must save ActiveLineText");
    let d3 = ProjectV4::load(&proj_path).expect("load d3");
    assert!(
        d3.line(&l0_id).unwrap().text.ends_with("_LINE_TAB"),
        "ActiveLineText edit missing on disk: {}",
        d3.line(&l0_id).unwrap().text
    );

    // 4. LineSpeaker -> type "_SPK" -> Tab to RemarkInput -> persists!
    s.apply_action(Action::CommitText("_SPK".to_string()));
    assert!(s.dirty);
    s.dispatch_click_with_blur_remap(Action::FocusTextInput(TextInputTarget::RemarkInput));
    assert!(!s.dirty);
    let d4 = ProjectV4::load(&proj_path).expect("load d4");
    assert!(
        d4.line(&l0_id).unwrap().speaker.ends_with("_SPK"),
        "LineSpeaker edit missing on disk: {}",
        d4.line(&l0_id).unwrap().speaker
    );

    // 5. CharacterName -> type "_CHR" -> mouse click RemarkInput -> persists!
    s.apply_action(Action::SelectTab(WorkbenchTab::Characters as usize));
    s.dispatch_click_with_blur_remap(Action::FocusTextInput(TextInputTarget::CharacterName));
    s.apply_action(Action::CommitText("_CHR".to_string()));
    assert!(s.dirty);
    assert_ne!(s.auto_saved_note, "Auto-saved");
    s.dispatch_click_with_blur_remap(Action::FocusTextInput(TextInputTarget::RemarkInput));
    assert!(!s.dirty);
    let d5 = ProjectV4::load(&proj_path).expect("load d5");
    assert!(
        d5.sheet(&c0_id).unwrap().character_id.ends_with("_CHR"),
        "CharacterName edit missing on disk: {}",
        d5.sheet(&c0_id).unwrap().character_id
    );

    // 6. Close window (`handle_close_requested`) while mid-typing in ShotTitle -> flushes to disk!
    s.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    s.dispatch_click_with_blur_remap(Action::FocusTextInput(TextInputTarget::ShotTitle));
    s.apply_action(Action::CommitText("_ONCLOSE".to_string()));
    assert!(s.dirty);
    assert!(handle_close_requested(&mut s), "close with unlocked ws must flush and exit");
    let d6 = ProjectV4::load(&proj_path).expect("load d6");
    assert!(
        d6.shot(&s0_id).unwrap().title.ends_with("_ONCLOSE"),
        "ShotTitle edit missing on disk after window close: {}",
        d6.shot(&s0_id).unwrap().title
    );

    let _ = fs::remove_dir_all(&ws);
}
