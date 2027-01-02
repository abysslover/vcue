//! Layer-2 VCUE orchestrator and unified CLI command registry.

pub mod build_ident;
mod cmd_helpers;
pub mod commands;
mod director_schema;
pub mod import_director;
pub mod registry;
mod render_batch_io;
mod render_batch_multi;
mod render_batch_multi_state;
mod render_batch_prepare;
pub mod render_batch_queue;
mod render_batch_resume;
pub mod segmented_film_assembly;
mod segmented_film_emit;
mod segmented_film_meta;
mod segmented_film_probe;
mod segmented_film_stitch;
pub mod still_image_correction;
mod still_image_correction_jobs;
pub mod v4_add_shot;
pub mod v4_advisor;
pub mod v4_bgm_duck;
pub mod v4_bgm_ops;
mod v4_bgm_validate;
mod v4_blocking_blender;
pub mod v4_blocking_ops;
mod v4_blocking_starter;
mod v4_cli;
mod v4_cli_advisor;
mod v4_cli_batch_queue;
mod v4_cli_live_gpu;
mod v4_cli_objects;
mod v4_cli_pipeline;
mod v4_cli_segments;
mod v4_cli_still;
mod v4_crud;
mod v4_draft_slate;
pub mod v4_export;
mod v4_export_part;
pub mod v4_import;
mod v4_import_blocking;
pub mod v4_keyframe_ops;
pub mod v4_lico_bridge;
pub mod v4_lico_sessions_config;
mod v4_lico_verify;
pub mod v4_live_gpu;
pub mod v4_objects;
mod v4_live_gpu_film;
mod v4_live_gpu_lock;
mod v4_live_gpu_workflow;
pub mod v4_pipeline;
pub mod v4_pipeline_audio;
mod v4_pipeline_backends;
mod v4_pipeline_stages;
mod v4_pipeline_video;
pub mod v4_plan_import;
mod v4_plan_sections;
mod v4_plan_text;
mod v4_remarks_cli;
mod v4_remarks_lock;
pub mod v4_remarks_ops;
pub mod v4_repair;
mod v4_repair_detached;
pub mod v4_review_timeline;
pub mod v4_sample;
pub mod v4_script;
pub mod v4_select_take;
pub mod v4_spatial_set_refs;
pub mod v4_still_set_refs;
pub mod v4_subtitles;
pub mod v4_take_import;
pub mod v4_voice_import;
pub mod v4_waveform;
pub mod v4_workflow;
pub mod v4_workspace_merge;
mod v4_workspace_merge_ops;
pub mod voice_silence_warn;

pub use commands::{dispatch, read_self_rss_kib, run_cli, CommandOutcome, DispatchOptions};
pub use import_director::{import_director_episode, validate_episode_id, ImportReport};
pub use registry::{
    all_commands, find_command, format_command_help_text, format_help_text, CommandSpec,
};
pub use render_batch_io::{
    APPROVED_FIRST_FRAME_SELECTION_KEPT_NOTE, APPROVED_TAKE_SELECTION_KEPT_NOTE,
};
pub use render_batch_queue::{
    dry_run_render_batch_queue, load_render_batch_job_files, run_render_batch_queue,
    run_render_batch_queue_multi, BatchDryRunItem, BatchDryRunReport, BatchQueueRunReport,
    MachineBatchSummary, MultiMachineBatchReport, RenderBatchQueueConfig,
    MAX_BATCH_CONSECUTIVE_ERRORS, MAX_BATCH_TRIES_PER_JOB,
};
pub use segmented_film_assembly::{
    build_segmented_film_jobs, detect_speech_frame_span, effective_segment_prompt,
    extract_segment_frame_png, h3_grid_frames, plan_and_emit_segmented_film_jobs,
    plan_talk_segment_bounds, plan_talk_segment_bounds_with_overrides,
    plan_two_part_mid_pin_trims, probe_comfy_mp4_metadata, register_stitched_segmented_take,
    slice_guide_video_segment, stitch_segmented_film, validate_safe_plan_write_path,
    verify_silent_wav_file, write_silent_wav, write_talk_speech_wav, EmitSegmentedJobsReport,
    ProbedComfySegmentMeta, RegisteredSegmentedTake, SegmentAssemblyProvenance, SegmentFirstImage,
    SegmentGuideSlice, SegmentProvenanceEntry, SegmentSpec, SegmentVoice, SegmentedFilmPlan,
    SpeechFrameSpan, StitchedFilmReport, TalkSegmentBounds, DEFAULT_SEGMENT_FPS,
    DEFAULT_SILENCE_CHANNELS, DEFAULT_SILENCE_SAMPLE_RATE, DEFAULT_SPEECH_FADE_OUT_MS,
    DEFAULT_SPEECH_RMS_THRESHOLD,
};
pub use still_image_correction::{
    build_still_correction_jobs, dry_run_single_live_still_job, format_correction_prompt,
    parse_ed_shorthand_spec, submit_single_live_still_job, CorrectionPromptStyle,
    LiveStillDryRunReport, LiveStillSubmitReport, SingleLiveStillRequest, StillCorrectionEntry,
    StillCorrectionJobItem, CORRECTION_CAMERA_SUFFIX, CORRECTION_KEEP_PREFIX,
    CORRECTION_NATURAL_SUFFIX,
};
pub use v4_bgm_duck::{compute_bgm_duck_and_dip_windows, BgmDipInput};
pub use v4_bgm_ops::{
    apply_bgm_plan_to_project, compute_god_bgm_mute_windows,
    compute_god_bgm_mute_windows_with_root, import_chapter_bgm_candidate,
    is_bgm_candidate_mock, is_god_speaker, rename_chapter_bgm_candidate,
    resolve_bgm_regions_to_mix_spans, select_chapter_bgm_candidate, BgmPieceInput, BgmPlanFile,
    DEFAULT_CHAPTER_BGM_DUCK_DB, DEFAULT_CHAPTER_BGM_GAIN_DB, GOD_BGM_FADE_IN_MS,
    GOD_BGM_FADE_OUT_MS,
};
pub use v4_blocking_ops::{
    add_2d_keyframe, build_blender_scene_spec, default_shot_blocking_for_shot, delete_spatial_set,
    discover_blender, evaluate_all_shots_blocking, evaluate_shot_blocking, import_2d_clip,
    merge_2d_animatic_result, merge_2d_clip_result, merge_blender_reimport_result,
    merge_blender_render_result, open_shot_in_blender_gui, parse_guidance_mode,
    pose_presets_catalog, prepare_2d_animatic_plan, prepare_2d_clip_plan,
    prepare_blender_reimport_plan, prepare_blender_render_plan, reimport_blender_passes_for_shot,
    remove_2d_keyframe, render_2d_animatic, render_blender_passes_for_shot, require_blender_bin,
    run_2d_animatic_detached, run_2d_clip_detached, run_blender_reimport_detached,
    run_blender_render_detached, set_shot_guidance_mode, update_shot_blocking, upsert_spatial_set,
    BlenderDiscoveryInfo, DetachedAnimatic2DPlan, DetachedBlenderReimportPlan,
    DetachedBlenderRenderPlan, DetachedBlenderRenderResult, DetachedClip2DPlan, PosePresetInfo,
};
pub use v4_live_gpu_lock::create_unique_temp_download_file_with_nanos;
pub use v4_import::{import_director_to_v4, ImportV4Report};
pub use v4_keyframe_ops::{
    approve_shot_first_frame, attach_shot_first_frame, select_shot_first_frame,
    set_shot_no_first_frame, validate_shot_ready_for_final_video,
    validate_shot_ready_for_video_tier,
};
pub use v4_live_gpu::{
    cancel_active_live_gpu_job, discard_active_live_gpu_record, dry_run_single_live_gpu_job,
    inspect_active_live_gpu_job, is_load_image_wired_in_workflow, submit_single_live_gpu_job,
    validate_live_media_file, validate_workflow_template_requirement, ActiveLiveGpuJob,
    LiveGpuCancelReport, LiveGpuDryRunReport, LiveGpuFilmInputs, LiveGpuRenderMode,
    LiveGpuSubmitReport, ProbedLiveMedia, SingleLiveGpuJobRequest, LIVE_GPU_ACTIVE_REL_PATH,
    LIVE_GPU_SUBMISSION_CONFIRMED, LIVE_GPU_SUBMISSION_UNCERTAIN,
};
pub use v4_pipeline::{
    prepare_live_gpu_ticket_guarded, promote_shot_tier, run_production_phase, run_stage,
    BgmPrefilterEntry, ExternalPluginStatus, LinePrefilterEntry, PhaseRunReport, StageItemOutcome,
    StageRunReport, StageRunRequest, TierPromoteReport,
};
pub use v4_pipeline_audio::{run_chapter_prefilter, ChapterPrefilterReport};
pub use v4_pipeline_backends::{collect_shot_recipe_inputs, collect_shot_recipe_inputs_for_tier};
pub use v4_plan_import::{
    create_project_from_markdown_plan, create_project_from_markdown_plan_no_fsync,
    import_markdown_plan_into_project,
    parse_markdown_chapter_plan, ParsedChapterPlan, ParsedCharacter, ParsedLine, ParsedShot,
    PlanImportSummary,
};
pub use v4_lico_bridge::{
    concise_lico_failure_reason, find_lico_bin, format_lico_remark_message,
    send_remark_to_lico_and_store_reply, spawn_lico_remark_send, verify_lico_session,
    verify_lico_session_with_timeout, workspace_lico_request_id, LicoSessionCheck,
};
pub use v4_lico_sessions_config::{
    filter_lico_sessions, global_lico_sessions_config_path, list_configured_lico_sessions,
    load_lico_sessions_config, project_lico_sessions_config_path, wildcard_match_case_insensitive,
    LicoSessionCatalog, LicoSessionOption, LicoSessionsConfig, LoadedLicoSessionsConfig,
    GLOBAL_LICO_SESSIONS_ENV, LICO_LIST_DEFAULT_TIMEOUT, LICO_SESSIONS_REL_PATH,
    SCHEMA_LICO_SESSIONS_V1,
};
pub use v4_remarks_ops::{
    add_remark, add_remark_with_about, add_remark_with_options, add_remark_with_options_no_fsync,
    carry_forward_remark, carry_forward_remark_no_fsync, format_unix_secs_rfc3339,
    get_remarks_lico_session, list_remarks, load_remarks, mark_shot_remarks_fixed,
    normalize_lico_session_name, populate_remark_context_version, prepare_remark_for_lico_retry,
    prepare_remark_for_lico_retry_no_fsync, reconcile_stale_sending_remarks,
    reconcile_stale_sending_remarks_no_fsync, reply_remark, reply_remark_with_about,
    resolve_remark, resolve_remark_no_fsync, set_remarks_lico_session,
    set_remarks_lico_session_no_fsync, update_remark_lico_delivery, update_remark_lico_state,
    utc_now_rfc3339,
};
pub use v4_add_shot::{
    add_shot_in_workspace, dry_run_add_shot_in_workspace, format_shot_tc, insert_shot_in_project,
    plan_add_shot_in_project, validate_safe_shot_id, AddShotReport, AddShotRequest,
    ShiftedShotSpan, ShotInsertPosition,
};
pub use v4_advisor::{
    filter_pending_proposals, probe_hardware_for_workspace, probe_hardware_with_samples,
    probe_local_samples_with_env, run_pipeline_advisor, LicoDiscoveryDispatch,
    PipelineAdvisorOutcome, ProbeHardwareOutcome, ProbeHardwareRequest, CLUSTER_CONFIG_FILENAME,
    DISCOVERY_SPEC_FILENAME, ENV_VCUE_PROBE_MOCK_CSV, ENV_VCUE_PROBE_MOCK_NCUE_JSON,
    ENV_VCUE_PROBE_OFFLINE,
};
pub use v4_select_take::{select_shot_take, SelectTakeReport};
pub use v4_spatial_set_refs::{
    add_set_refs_in_workspace, dry_run_add_set_refs_in_workspace, AddSetRefsReport,
    AddSetRefsRequest, RegisteredSetRefItem, SpatialSetRefInput,
};
pub use v4_still_set_refs::{
    resolve_shot_still_images, resolve_shot_still_images_with_objects, resolve_still_provider,
    ResolvedStillImages, SetRefInheritanceReport,
};
pub use v4_objects::{
    add_object, add_object_in_project, add_object_ref_image, create_object_gen_request,
    default_object_profile, default_object_resolution, link_object_shot, next_object_provider,
    parse_image_dimensions, resolve_shot_object_refs, toggle_object_lock, update_object_fields,
    AddObjectInput, ObjectGenRequestInput, ObjectRefInheritanceReport, ObjectRefInput,
    OBJECT_GEN_PROVIDERS, OBJECT_REQUESTS_REL_DIR, SCHEMA_OBJECT_GEN_JOB,
};
pub use v4_take_import::{
    import_take_for_shot, import_take_for_shot_with_config, import_take_for_shot_with_options,
    import_takes_from_dir, import_takes_from_dir_with_config, import_takes_from_dir_with_options,
    TakeImportItem, TakeImportOptions, TakeImportSummary,
};
pub use v4_voice_import::{
    import_voice_for_line, import_voices_from_dir, VoiceImportItem, VoiceImportSummary,
};
pub use v4_review_timeline::{
    format_review_ref, parse_review_ref, ChapterTimeline, ChapterTimelineSpan, ParsedReviewJump,
    PlaybackSpeed, ReviewClock, ReviewLoopMode,
};
pub use v4_sample::{create_gen09_sample_project, SampleProjectReport};
pub use v4_script::{clean_user_facing_direction, effective_chapter_script};
pub use v4_subtitles::{
    build_chapter_srt_string, export_v4_subtitles_srt, export_v4_subtitles_srt_for_part,
};
pub use v4_waveform::{
    compute_chapter_waveform_summary, ChapterWaveformSummary, WaveMusicSpan, WaveVoiceSegment,
    MAX_WAVEFORM_BUCKETS,
};
pub use v4_workspace_merge::{save_v4_history_merging_disk_no_fsync, HistoryDiskUpdate};
pub use v4_workspace_merge_ops::{merge_external_disk_history, merge_external_disk_project};
pub use voice_silence_warn::{check_20step_voice_edge_silence, VoiceSilenceWarning};
pub use v4_workflow::{
    acknowledge_seam_warning_for_take_v4, acknowledge_seam_warning_v4,
    add_character_sheet_to_project, add_line_to_project, add_shot_to_project,
    adjust_shot_duration, adopt_repair_candidate, allocate_next_candidate_take_id,
    allocate_next_repair_id, apply_adopt_repair_candidate_in_memory,
    apply_approve_selected_take_in_memory, apply_approve_selected_take_verified_in_memory,
    apply_redo_preserving_media, apply_undo_preserving_media, approve_selected_take,
    assign_line_to_shot, backup_corrupt_history, create_blank_v4_project,
    create_repair_and_splice_candidate, create_repair_and_splice_candidate_with_cancel,
    delete_line_from_project, delete_shot_from_project, export_v4_chapter,
    export_v4_chapter_for_part, export_v4_chapter_with_cancel, export_v4_chapter_with_mode,
    export_v4_chapter_with_options, is_automated_registration_undo_label, line_assigned_shot_id,
    line_audio_duration_frames, load_v4_workspace, load_v4_workspace_recovering_history,
    load_v4_workspace_recovering_history_with_sha,
    mark_seam_reviewed, merge_detached_splice_in_memory, merge_detached_splice_result,
    move_shot_in_project, next_free_line_offset_frames, plan_repair_id_for_upsert,
    preserve_media_on_history_restore, redo_v4, run_repair_splice_detached, save_v4_workspace,
    save_v4_workspace_pair, save_v4_workspace_pair_merging_disk,
    save_v4_workspace_pair_merging_disk_no_fsync,
    save_v4_workspace_pair_merging_disk_with_report,
    save_v4_workspace_pair_merging_disk_with_timeout, set_shot_line_offset,
    unassign_line_from_shot, undo_v4, update_line_text_safely, upsert_or_fork_repair,
    validate_chapter_line_timings, validate_repair_keyframe_on_disk,
    verify_take_video_for_approval, workspace_project_sha256,
    CandidateBuildReport, ChapterExportReport, DetachedSpliceResult, ExportMode,
    LineTimingViolation, V4ExportReport,
};
