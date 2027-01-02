//! Consolidated E2E integration test harness for `vcue-core`.
//!
//! Contains heavy integration tests invoking `ffmpeg`, `ffprobe`, `blender`,
//! `export_v4_chapter`, `synthesize_shot_mp4`, `create_gen09_sample_project`,
//! real media/proxy encoding, or mock live-GPU HTTP batch servers.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Captures the original base temp directory once before any test can mutate `TMPDIR`,
/// so parallel tests never allocate scratch folders inside another test's ephemeral `TMPDIR`.
pub(crate) fn base_temp_dir() -> &'static Path {
    static BASE: OnceLock<PathBuf> = OnceLock::new();
    BASE.get_or_init(|| {
        std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
    })
    .as_path()
}

/// Shared process-wide mutex for tests that temporarily mutate environment variables
/// (`TMPDIR`, `VCUE_RESERVED_GPUS`, `VCUE_GPU_POLICY_PATH`, `VCUE_LIVE_GPU_MAX_WAIT_SECS`,
/// `VCUE_LICO_BIN`).
pub(crate) fn env_lock() -> &'static Mutex<()> {
    let _ = base_temp_dir();
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

#[path = "e2e/r11_import_race_and_lock.rs"]
mod r11_import_race_and_lock;
#[path = "e2e/r12_repair_merge_and_voice.rs"]
mod r12_repair_merge_and_voice;
#[path = "e2e/r43_undo_and_fail_closed.rs"]
mod r43_undo_and_fail_closed;
#[path = "e2e/r47_user_media_undo_queue_redo.rs"]
mod r47_user_media_undo_queue_redo;
#[path = "e2e/v10_lico_and_take_import.rs"]
mod v10_lico_and_take_import;
#[path = "e2e/v11_perf_parts_bulk_cli.rs"]
mod v11_perf_parts_bulk_cli;
#[path = "e2e/v12_dual_stems_and_god_duck.rs"]
mod v12_dual_stems_and_god_duck;
#[path = "e2e/v16_version_remarks.rs"]
mod v16_version_remarks;
#[path = "e2e/v2_v6_keyframe_face.rs"]
mod v2_v6_keyframe_face;
#[path = "e2e/v4_batch_timing_and_engine.rs"]
mod v4_batch_timing_and_engine;
#[path = "e2e/v4_blocking_ops_test.rs"]
mod v4_blocking_ops_test;
#[path = "e2e/v4_draft_slate_export.rs"]
mod v4_draft_slate_export;
#[path = "e2e/v4_e2e_workflow.rs"]
mod v4_e2e_workflow;
#[path = "e2e/v4_full_pipeline_e2e.rs"]
mod v4_full_pipeline_e2e;
#[path = "e2e/v4_live_gpu_audit.rs"]
mod v4_live_gpu_audit;
#[path = "e2e/v4_live_gpu_film_e2e.rs"]
mod v4_live_gpu_film_e2e;
#[path = "e2e/v4_live_gpu_r18_regression.rs"]
mod v4_live_gpu_r18_regression;
#[path = "e2e/v4_live_gpu_r19_regression.rs"]
mod v4_live_gpu_r19_regression;
#[path = "e2e/v4_live_gpu_r20_regression.rs"]
mod v4_live_gpu_r20_regression;
#[path = "e2e/v4_live_gpu_r24_regression.rs"]
mod v4_live_gpu_r24_regression;
#[path = "e2e/v4_live_gpu_r7_regression.rs"]
mod v4_live_gpu_r7_regression;
#[path = "e2e/v4_live_gpu_r8_regression.rs"]
mod v4_live_gpu_r8_regression;
#[path = "e2e/v4_live_gpu_r9_regression.rs"]
mod v4_live_gpu_r9_regression;
#[path = "e2e/v4_local_gpu_3b_e2e.rs"]
mod v4_local_gpu_3b_e2e;
#[path = "e2e/v4_r30_3b_regression.rs"]
mod v4_r30_3b_regression;
#[path = "e2e/v4_r31_order4_regression.rs"]
mod v4_r31_order4_regression;
#[path = "e2e/v4_r34_batch_robustness.rs"]
mod v4_r34_batch_robustness;
#[path = "e2e/v4_r35_segments_regression.rs"]
mod v4_r35_segments_regression;
#[path = "e2e/v4_r3_core_audit.rs"]
mod v4_r3_core_audit;
#[path = "e2e/v4_r40_both_resume_no_dup.rs"]
mod v4_r40_both_resume_no_dup;
#[path = "e2e/v4_r41_input_hash_and_external_stitch.rs"]
mod v4_r41_input_hash_and_external_stitch;
#[path = "e2e/v4_r45_stitch_role_set_diff.rs"]
mod v4_r45_stitch_role_set_diff;
#[path = "e2e/v4_r4_core_audit.rs"]
mod v4_r4_core_audit;
#[path = "e2e/v4_r53_film_20step_final.rs"]
mod v4_r53_film_20step_final;
#[cfg(feature = "test-loopback")]
#[path = "e2e/v4_r54_batch_p2_and_select.rs"]
mod v4_r54_batch_p2_and_select;
#[path = "e2e/v4_r55_select_take_cli.rs"]
mod v4_r55_select_take_cli;
#[path = "e2e/v4_r56_voice_silence_warning.rs"]
mod v4_r56_voice_silence_warning;
#[path = "e2e/v4_r57_import_take_keep_selection.rs"]
mod v4_r57_import_take_keep_selection;
#[path = "e2e/v4_r59_add_shot_cli.rs"]
mod v4_r59_add_shot_cli;
#[path = "e2e/v4_r5_core_audit.rs"]
mod v4_r5_core_audit;
#[path = "e2e/v4_r66_spatial_set_refs_cli.rs"]
mod v4_r66_spatial_set_refs_cli;
#[path = "e2e/v4_r6_core_audit.rs"]
mod v4_r6_core_audit;
#[path = "e2e/v4_r75_still_providers_and_set_refs.rs"]
mod v4_r75_still_providers_and_set_refs;
#[path = "e2e/v4_r76_cluster_transport_and_gpu_lock.rs"]
mod v4_r76_cluster_transport_and_gpu_lock;
#[path = "e2e/v4_r77_tts_supertonic_and_mae_bridge.rs"]
mod v4_r77_tts_supertonic_and_mae_bridge;
#[path = "e2e/v4_r78_objects_cli.rs"]
mod v4_r78_objects_cli;
#[path = "e2e/v4_r81_hardware_probe_and_catalog_update.rs"]
mod v4_r81_hardware_probe_and_catalog_update;
#[path = "e2e/v4_render_batch_queue_e2e.rs"]
mod v4_render_batch_queue_e2e;
#[path = "e2e/v4_segmented_film_e2e.rs"]
mod v4_segmented_film_e2e;
#[path = "e2e/v4_still_correction_e2e.rs"]
mod v4_still_correction_e2e;
#[path = "e2e/v9_speaker_and_subtitles.rs"]
mod v9_speaker_and_subtitles;
#[path = "e2e/v_bgm_e2e.rs"]
mod v_bgm_e2e;
#[path = "e2e/v_bgm_pieces_god_boundary.rs"]
mod v_bgm_pieces_god_boundary;
