//! Consolidated fast `vcue-gui` integration test harness.
//!
//! Covers pure GUI state, layout, keyboard navigation, text/IME editing, remarks,
//! speaker palette, Watch/Plan sync, 3-way merge, and Watch position auto-save tests
//! without heavy `ffmpeg` pipelines, multi-second sleeps, or process-wide env mutations.

#[path = "common/mod.rs"]
mod common;

#[path = "fast/r9_concurrent_save_merge.rs"]
mod r9_concurrent_save_merge;
#[path = "fast/r13_selection_after_merge.rs"]
mod r13_selection_after_merge;
#[path = "fast/r14_blur_remap_and_ids.rs"]
mod r14_blur_remap_and_ids;
#[path = "fast/r15_blur_kf_and_candidate.rs"]
mod r15_blur_kf_and_candidate;
#[path = "fast/r16_blocking_char_dup.rs"]
mod r16_blocking_char_dup;
#[path = "fast/r45_text_focus_blur_save.rs"]
mod r45_text_focus_blur_save;
#[path = "fast/r52_text_cursor_selection_and_ime.rs"]
mod r52_text_cursor_selection_and_ime;
#[path = "fast/r53_text_entity_binding_and_bidi_safety.rs"]
mod r53_text_entity_binding_and_bidi_safety;
#[path = "fast/r54_disk_save_error_banner.rs"]
mod r54_disk_save_error_banner;
#[path = "fast/r56_f_key_video_pane_expand.rs"]
mod r56_f_key_video_pane_expand;
#[path = "fast/r59_add_shot_and_three_way_concurrent_save.rs"]
mod r59_add_shot_and_three_way_concurrent_save;
#[path = "fast/r60_watch_to_plan_shot_sync.rs"]
mod r60_watch_to_plan_shot_sync;
#[path = "fast/r62_remarks_async_fsync.rs"]
mod r62_remarks_async_fsync;
#[path = "fast/r65_characters_tab_keyboard_nav.rs"]
mod r65_characters_tab_keyboard_nav;
#[path = "fast/r66_blocking_spatial_set_2d_refs.rs"]
mod r66_blocking_spatial_set_2d_refs;
#[path = "fast/r68_speaker_voice_track_colors.rs"]
mod r68_speaker_voice_track_colors;
#[path = "fast/r69_watch_last_position_autosave.rs"]
mod r69_watch_last_position_autosave;
#[path = "fast/r70_video_tab_current_shot_loop.rs"]
mod r70_video_tab_current_shot_loop;
#[path = "fast/r72_korean_ime_shortcuts.rs"]
mod r72_korean_ime_shortcuts;
#[path = "fast/r73_cinema_subtitle_toggle.rs"]
mod r73_cinema_subtitle_toggle;
#[path = "fast/r79_objects_tab_and_shortcut_labels.rs"]
mod r79_objects_tab_and_shortcut_labels;
#[path = "fast/r80_universal_shortcuts_and_click_hints.rs"]
mod r80_universal_shortcuts_and_click_hints;
#[path = "fast/r81_diag_hardware_advisor_panel.rs"]
mod r81_diag_hardware_advisor_panel;
#[path = "fast/v13_v14_v15_ui.rs"]
mod v13_v14_v15_ui;
#[path = "fast/v16_native_version_remarks.rs"]
mod v16_native_version_remarks;
#[path = "fast/v17_gui_regression.rs"]
mod v17_gui_regression;
