//! Consolidated E2E integration test harness for `vcue-web`.
//!
//! Contains heavy Web Studio tests invoking `/api/export`, `create_gen09_sample_project`,
//! `synthesize_shot_mp4` (`ffmpeg`/`ffprobe`), headless Blender rendering, BGM timeline rendering,
//! or mock live-GPU HTTP server orchestration.

#[allow(dead_code)]
#[path = "common/mod.rs"]
pub(crate) mod common;

#[path = "e2e/r13_web_selection_after_merge.rs"]
mod r13_web_selection_after_merge;
#[path = "e2e/r14_web_dom_id_and_poll.rs"]
mod r14_web_dom_id_and_poll;
#[path = "e2e/r15_web_blocking_draft_and_ids.rs"]
mod r15_web_blocking_draft_and_ids;
#[path = "e2e/r16_web_blocking_char_edge.rs"]
mod r16_web_blocking_char_edge;
#[path = "e2e/r36_web_approve_sha_guard.rs"]
mod r36_web_approve_sha_guard;
#[path = "e2e/r43_web_undo_and_unreadable_disk.rs"]
mod r43_web_undo_and_unreadable_disk;
#[path = "e2e/r49_web_lico_session_verify.rs"]
mod r49_web_lico_session_verify;
#[path = "e2e/r50_web_lico_delivery_and_retry.rs"]
mod r50_web_lico_delivery_and_retry;
#[path = "e2e/r9_web_concurrent_save_merge.rs"]
mod r9_web_concurrent_save_merge;
#[path = "e2e/v10_web_watch_e2e.rs"]
mod v10_web_watch_e2e;
#[path = "e2e/v11_web_parts_bgm_rename.rs"]
mod v11_web_parts_bgm_rename;
#[path = "e2e/v16_web_version_remarks.rs"]
mod v16_web_version_remarks;
#[path = "e2e/v2_v6_web_api.rs"]
mod v2_v6_web_api;
#[path = "e2e/v3_v4_regression_test.rs"]
mod v3_v4_regression_test;
#[path = "e2e/v_bgm_web_api.rs"]
mod v_bgm_web_api;
#[path = "e2e/web_api_e2e.rs"]
mod web_api_e2e;
#[path = "e2e/web_live_gpu_api.rs"]
mod web_live_gpu_api;
