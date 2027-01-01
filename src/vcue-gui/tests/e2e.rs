//! Consolidated E2E `vcue-gui` integration test harness.
//!
//! Covers heavy `ffmpeg`/chapter-export pipelines, multi-second continuous playback
//! and memory-budget checks, large-disk/async-startup stress tests, OS `flock`
//! contention tests, and subprocess/environment-mutating UX suites.

#[path = "common/mod.rs"]
mod common;

#[path = "e2e/audit_r3.rs"]
mod audit_r3;
#[path = "e2e/audit_r4.rs"]
mod audit_r4;
#[path = "e2e/audit_r5.rs"]
mod audit_r5;
#[path = "e2e/audit_r6.rs"]
mod audit_r6;
#[path = "e2e/blocking_ux.rs"]
mod blocking_ux;
#[path = "e2e/genesis9_ux_e2e.rs"]
mod genesis9_ux_e2e;
#[path = "e2e/memory_budget.rs"]
mod memory_budget;
#[path = "e2e/memory_budget_r3.rs"]
mod memory_budget_r3;
#[path = "e2e/r29_shot_version_list.rs"]
mod r29_shot_version_list;
#[path = "e2e/r29_ui_no_freeze_async.rs"]
mod r29_ui_no_freeze_async;
#[path = "e2e/r33_lock_save_quit_async.rs"]
mod r33_lock_save_quit_async;
#[path = "e2e/r33_p2_cancel_preview_layout.rs"]
mod r33_p2_cancel_preview_layout;
#[cfg(unix)]
#[path = "e2e/r37_audio_reload_chapter_and_nonblocking.rs"]
mod r37_audio_reload_chapter_and_nonblocking;
#[path = "e2e/r38_gui_p1_hotreload_undo_close.rs"]
mod r38_gui_p1_hotreload_undo_close;
#[path = "e2e/r43_gui_undo_and_quit_notice.rs"]
mod r43_gui_undo_and_quit_notice;
#[cfg(unix)]
#[path = "e2e/r46_audio_error_and_chapter_mix.rs"]
mod r46_audio_error_and_chapter_mix;
#[path = "e2e/r48_chapter_mix_content_key.rs"]
mod r48_chapter_mix_content_key;
#[path = "e2e/r49_gui_lico_session_verify.rs"]
mod r49_gui_lico_session_verify;
#[path = "e2e/r50_gui_lico_retry_and_verify_races.rs"]
mod r50_gui_lico_retry_and_verify_races;
#[path = "e2e/r51_chapter_watch_audio_and_shot_ducking.rs"]
mod r51_chapter_watch_audio_and_shot_ducking;
#[path = "e2e/r55_async_fsync_and_ime_dedup.rs"]
mod r55_async_fsync_and_ime_dedup;
#[path = "e2e/r57_nonblocking_startup_and_md_load.rs"]
mod r57_nonblocking_startup_and_md_load;
#[path = "e2e/r58_nonblocking_startup_edge_cases.rs"]
mod r58_nonblocking_startup_edge_cases;
#[path = "e2e/r61_video_version_insert_to_remark.rs"]
mod r61_video_version_insert_to_remark;
#[path = "e2e/r63_lico_session_selector_ui.rs"]
mod r63_lico_session_selector_ui;
#[path = "e2e/r64_video_version_switch_single_playback.rs"]
mod r64_video_version_switch_single_playback;
#[path = "e2e/r67_audio_preview_cache_and_boundary.rs"]
mod r67_audio_preview_cache_and_boundary;
#[path = "e2e/r71_hd_native_preview_playback.rs"]
mod r71_hd_native_preview_playback;
#[path = "e2e/r74_pause_click_no_flicker.rs"]
mod r74_pause_click_no_flicker;
#[path = "e2e/v0_main_screen.rs"]
mod v0_main_screen;
#[path = "e2e/v7_review_player.rs"]
mod v7_review_player;
#[path = "e2e/v8_bgm3_ui.rs"]
mod v8_bgm3_ui;
#[path = "e2e/v10_native_watch_e2e.rs"]
mod v10_native_watch_e2e;
#[path = "e2e/v11_watch_polish.rs"]
mod v11_watch_polish;
#[path = "e2e/v12_dual_lane_watch.rs"]
mod v12_dual_lane_watch;
#[path = "e2e/workbench.rs"]
mod workbench;
