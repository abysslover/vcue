//! R54 [P2] Persistent GUI warning when `vcue_project.json` on disk cannot be read or saved.
//!
//! Verifies that an open desktop window NEVER silently pretends edits are saved when disk
//! persistence fails (incompatible schema `unknown field`, corrupt JSON, deleted project file,
//! or unwritable directory):
//! 1. Keeps `disk_save_error()` set with the real reason across tab switches, shot selection,
//!    language toggles, history writes, and subsequent edits.
//! 2. Renders the persistent red warning banner (with `Retry Save` button) and red footer status.
//! 3. Blocks first quit (`Action::Quit`) so unsaved edits cannot be silently discarded.
//! 4. Preserves unsaved edits via 3-way merge and clears the warning once disk is repaired and
//!    saved or reloaded cleanly.

use cosmic_text::SwashCache;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use vcue_core::create_gen09_sample_project;
use vcue_core::v4_sample::SAMPLE_SHOT1_ID;
use vcue_gui::paint::render_to_buffer;
use vcue_gui::state::{WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::{Action, Controls, TextInputTarget};
use vcue_gui_primitives::STATUS_FAIL;
use vcue_model::{ProjectV4, PROJECT_V4_FILENAME};

fn fresh_ws(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(1);
    let dir = std::env::temp_dir().join(format!(
        "vcue_r54_save_err_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir ws");
    create_gen09_sample_project(&dir).expect("seed sample workspace");
    dir
}

fn inject_unknown_field_in_recipe(ws: &Path) -> String {
    let p = ws.join(PROJECT_V4_FILENAME);
    let orig = fs::read_to_string(&p).expect("read project.json");
    let mut v: Value = serde_json::from_str(&orig).expect("parse project.json");
    let take0 = &mut v["takes"][0];
    if take0["recipe"].is_null() {
        take0["recipe"] = serde_json::json!({
            "engine": "comfyui:minimax_h3",
            "workflow_sha": "abc",
            "prompt": "test",
            "seed": 1,
            "inputs": [],
            "steps": 20
        });
    } else {
        take0["recipe"]["steps"] = serde_json::json!(20);
    }
    let broken = serde_json::to_string_pretty(&v).unwrap();
    fs::write(&p, format!("{broken}\n")).expect("write broken project.json");
    orig
}

fn render_and_count_banner_fail_pixels(state: &WorkbenchState) -> (usize, usize, bool) {
    let (w, h) = (1280usize, 800usize);
    let mut buf = vec![0u32; w * h];
    let mut controls = Controls::default();
    let mut fs_sys = crate::common::font_system();
    let mut swash = SwashCache::new();
    render_to_buffer(state, &mut controls, &mut fs_sys, &mut swash, &mut buf, w, h);

    // Count exact save-error banner fill (`0xFF34_161A`) pixels in the top banner region (y in 56..200)
    // and check for the banner's clickable Retry Save button (`Action::SaveTimeline`).
    let mut banner_bg_px = 0usize;
    let mut red_px = 0usize;
    for y in 56..200 {
        let row = &buf[y * w..(y + 1) * w];
        banner_bg_px += row.iter().filter(|&&c| c == 0xFF34_161A).count();
        red_px += row.iter().filter(|&&c| c == STATUS_FAIL).count();
    }
    let has_retry_hit = (56..200)
        .step_by(4)
        .any(|y| {
            (w - 150..w - 14)
                .step_by(6)
                .any(|x| controls.hit_at(x as f32, y as f32) == Some(Action::SaveTimeline))
        });
    (banner_bg_px, red_px, has_retry_hit)
}

#[test]
fn unreadable_disk_project_keeps_persistent_save_error_banner_and_recovers_without_losing_edits() {
    let _env_read = crate::common::env_read_guard();
    let ws = fresh_ws("unknown_field");
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    assert!(state.project_loaded);
    assert!(state.disk_save_error().is_none());
    assert_eq!(state.auto_saved_note, state.i18n.t("status.autosaved"));

    let (bg_before, _red_before, retry_before) = render_and_count_banner_fail_pixels(&state);
    assert_eq!(bg_before, 0, "clean workspace should not show red save-error banner");
    assert!(!retry_before);

    // 1. Externally inject an unknown field (`steps`) into vcue_project.json (exact P1 repro)
    let orig_json = inject_unknown_field_in_recipe(&ws);
    assert!(
        state.poll_external_disk_changes(),
        "external unreadable disk file must trigger immediate UI repaint"
    );
    let err1 = state
        .disk_save_error()
        .expect("disk_save_error must be set when external project.json cannot be read");
    assert!(
        err1.contains("steps") || err1.contains("unknown field"),
        "error reason must surface serde failure, got: {err1}"
    );
    assert_eq!(state.auto_saved_note, state.i18n.t("status.save_failed_note"));

    // 2. Banner renders visibly with Retry Save button and persists across tabs, nav, & lang toggle
    for tab in [
        WorkbenchTab::Main,
        WorkbenchTab::Chapter,
        WorkbenchTab::Sound,
        WorkbenchTab::Video,
        WorkbenchTab::Export,
    ] {
        state.apply_action(Action::SelectTab(tab as usize));
        assert!(
            state.disk_save_error().is_some(),
            "switching to tab {tab:?} must NOT clear disk_save_error"
        );
        assert_eq!(state.auto_saved_note, state.i18n.t("status.save_failed_note"));
        let (bg_px, red_px, has_retry) = render_and_count_banner_fail_pixels(&state);
        assert!(bg_px > 5_000, "tab {tab:?} must render visible crimson save-error banner (bg={bg_px})");
        assert!(red_px > 400, "tab {tab:?} must render visible red save-error accent (px={red_px})");
        assert!(has_retry, "tab {tab:?} banner must expose clickable Retry Save button");
    }

    state.apply_action(Action::CycleLanguage);
    assert!(state.disk_save_error().is_some());
    assert_eq!(
        state.auto_saved_note,
        state.i18n.t("status.save_failed_note"),
        "language toggle must keep localized save_failed_note"
    );

    // 3. Edit shot title & blur while disk file is still unreadable: must NOT pretend auto-saved!
    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    state.apply_action(Action::SelectShot(0));
    state.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    state.apply_action(Action::CommitText(" [unsaved edit]".to_string()));
    state.apply_action(Action::BlurTextInput);

    assert!(state.dirty, "failed save on blur must keep dirty=true");
    assert!(state.disk_save_error().is_some(), "failed save on blur must keep disk_save_error");
    assert_eq!(state.auto_saved_note, state.i18n.t("status.save_failed_note"));

    // Non-text edit that previously swallowed `let _ = self.persist_workspace()` must also keep error
    state.apply_action(Action::AdjustShotDuration(4));
    assert!(state.dirty);
    assert!(state.disk_save_error().is_some());
    assert_eq!(state.auto_saved_note, state.i18n.t("status.save_failed_note"));

    // First quit attempt must be blocked because edits are unsaved and flush fails!
    assert!(!state.apply_action(Action::Quit), "first Quit must be blocked while save fails");
    assert!(state.pending_quit_confirm);
    assert!(state.disk_save_error().is_some());

    // 4. Repair disk project.json and click Retry Save (`Action::SaveTimeline`):
    //    must persist the unsaved edits to disk and clear the warning banner!
    fs::write(ws.join(PROJECT_V4_FILENAME), &orig_json).expect("restore valid project.json");
    state.apply_action(Action::SaveTimeline);
    state.flush_background_fsync();
    state.poll_background_tasks();
    assert!(state.disk_save_error().is_none(), "Retry Save after repair must clear banner");
    assert!(!state.dirty);
    assert_eq!(state.auto_saved_note, state.i18n.t("status.autosaved"));
    let (bg_after, _red_after, retry_after) = render_and_count_banner_fail_pixels(&state);
    assert_eq!(bg_after, 0, "banner must disappear after successful save");
    assert!(!retry_after, "banner retry button must disappear after successful save");

    let reloaded = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("reload repaired project");
    let shot1 = reloaded.shot(SAMPLE_SHOT1_ID).expect("shot 1");
    assert!(
        shot1.title.ends_with(" [unsaved edit]"),
        "unsaved title edit must survive recovery and land on disk, got: {}",
        shot1.title
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn external_repair_poll_preserves_unsaved_edits_and_missing_file_is_detected() {
    let _env_read = crate::common::env_read_guard();
    let ws = fresh_ws("poll_recover_and_missing");
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    assert!(state.disk_save_error().is_none());

    // Break disk project.json WITHOUT polling first, then edit & blur directly
    let orig_json = inject_unknown_field_in_recipe(&ws);
    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    state.apply_action(Action::SelectShot(0));
    state.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    state.apply_action(Action::CommitText(" [복구보존]".to_string()));
    state.apply_action(Action::BlurTextInput);
    assert!(state.dirty);
    assert!(state.disk_save_error().is_some());
    assert_eq!(state.auto_saved_note, state.i18n.t("status.save_failed_note"));

    // Restore valid disk file with a slight content/size difference so mtime/size stamp changes
    let mut v: Value = serde_json::from_str(&orig_json).unwrap();
    v["chapter"]["title"] = serde_json::json!("Recovered Chapter Title");
    fs::write(
        ws.join(PROJECT_V4_FILENAME),
        format!("{}\n", serde_json::to_string_pretty(&v).unwrap()),
    )
    .unwrap();

    // External poll sees repaired file -> 3-way merges local unsaved title edit and flushes to disk!
    assert!(state.poll_external_disk_changes());
    assert!(state.disk_save_error().is_none(), "repaired poll + flush must clear error");
    assert!(!state.dirty);
    let saved = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).unwrap();
    assert_eq!(saved.chapter.title, "Recovered Chapter Title");
    assert!(
        saved.shot(SAMPLE_SHOT1_ID).unwrap().title.ends_with(" [복구보존]"),
        "external reload after disk repair must NOT wipe unsaved local edits"
    );

    // Deleting vcue_project.json while window is open must trigger persistent banner
    fs::remove_file(ws.join(PROJECT_V4_FILENAME)).unwrap();
    assert!(state.poll_external_disk_changes());
    let miss_err = state.disk_save_error().expect("deleted project file must raise disk_save_error");
    assert!(miss_err.contains("missing"), "got: {miss_err}");
    assert_eq!(state.auto_saved_note, state.i18n.t("status.save_failed_note"));

    // Retry Save recreates vcue_project.json cleanly from memory and clears the error
    state.apply_action(Action::SaveTimeline);
    assert!(state.disk_save_error().is_none());
    assert!(ws.join(PROJECT_V4_FILENAME).is_file());

    let _ = fs::remove_dir_all(&ws);
}

#[cfg(unix)]
#[test]
fn unwritable_workspace_dir_and_history_saves_never_clear_save_error_until_real_save_succeeds() {
    let _env_read = crate::common::env_read_guard();
    use std::os::unix::fs::PermissionsExt;

    let ws = fresh_ws("unwritable_dir");
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    assert!(state.disk_save_error().is_none());

    // Lock workspace directory to 0o555 so atomic project save fails with PermissionDenied
    fs::set_permissions(&ws, fs::Permissions::from_mode(0o555)).unwrap();
    // Skip only if running with root/CAP_DAC_OVERRIDE where 0555 is still writable
    let probe = ws.join(".write_probe");
    if fs::write(&probe, b"x").is_ok() {
        let _ = fs::remove_file(&probe);
        let _ = fs::set_permissions(&ws, fs::Permissions::from_mode(0o755));
        let _ = fs::remove_dir_all(&ws);
        return;
    }

    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    state.apply_action(Action::SelectShot(0));
    state.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    state.apply_action(Action::CommitText(" [권한오류]".to_string()));
    state.apply_action(Action::BlurTextInput);

    assert!(state.dirty, "permission error on save must keep dirty=true");
    assert!(state.disk_save_error().is_some(), "permission error must populate disk_save_error");
    assert_eq!(state.auto_saved_note, state.i18n.t("status.save_failed_note"));

    // Navigating shots triggers persist_history_async; must NEVER reset auto_saved_note to Auto-saved!
    state.apply_action(Action::SelectShot(1));
    state.apply_action(Action::SelectShot(0));
    assert!(state.disk_save_error().is_some());
    assert_eq!(state.auto_saved_note, state.i18n.t("status.save_failed_note"));

    // Restore write permission and Retry Save -> persists edit & clears banner
    fs::set_permissions(&ws, fs::Permissions::from_mode(0o755)).unwrap();
    state.apply_action(Action::SaveTimeline);
    state.flush_background_fsync();
    state.poll_background_tasks();
    assert!(state.disk_save_error().is_none());
    assert!(!state.dirty);
    assert_eq!(state.auto_saved_note, state.i18n.t("status.autosaved"));
    let saved = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).unwrap();
    assert!(saved.shot(SAMPLE_SHOT1_ID).unwrap().title.ends_with(" [권한오류]"));

    let _ = fs::remove_dir_all(&ws);
}
