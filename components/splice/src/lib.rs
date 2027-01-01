pub mod animatic;
pub mod bridge_mae;
pub mod ffmpeg_pipe;
pub mod laplacian;
pub mod pipeline;
pub mod png_io;
pub mod proxy;
mod proxy_decoder;
pub mod rain_guide_video;
pub mod repair;
pub mod ring_buffer;
pub mod seam;
pub mod span_splice;
pub mod synth_media;
mod synth_render;

pub use animatic::{
    normalize_2d_clip_for_v2v, render_2d_animatic_mp4, split_keyframe_frame_counts,
    Animatic2DRequest, Animatic2DResult,
};
pub use bridge_mae::{
    compute_frame_mae, detect_seam_mae_jumps, detect_video_boundary_mae, emit_bridge_anchor_pngs,
    extract_video_frame_to_png, plan_silent_first_last_bridges, stitch_segments_with_bridges,
    write_silent_pcm16_wav, BoundaryMaeReport, BridgeSegmentSpec, BridgeStitchResult,
    SeamJumpEvent, SilentBridgeSpan, SilentWindow, DEFAULT_BRIDGE_FRAMES,
    DEFAULT_MAE_JUMP_THRESHOLD,
};
pub use ffmpeg_pipe::{
    build_assemble_bt709_ledger_cmd, build_extract_bt709_png_ledger_cmd, check_cancelled,
    is_cancelled, run_command_cancellable, FfmpegPipeCommand,
};
pub use laplacian::{
    composite_roi_laplacian, composite_roi_multiband, feathered_mask_from_roi_box,
    fit_donut_ring_gain_bias, verify_pixel_lock, PixelLockReport, RoiCompositeResult, RoiMask,
    DONUT_RING_PX,
};
pub use pipeline::{
    execute_one_take_repair_on_ledger, find_ffmpeg_bin, list_ledger_pngs, read_process_rss_kib,
    read_rgb_png, run_assemble_bt709_mp4, run_extract_bt709_png_ledger,
    run_generate_synthetic_test_mp4, write_rgb_png, BridgeSource, ExecutedRepairResult,
    RepairExecutionConfig,
};
pub use proxy::{
    decode_proxy_window, decode_proxy_window_with_in_frame, extract_anchor_candidates,
    extract_anchor_candidates_with_in_frame, kill_tracked_process_group,
    measure_playback_rss_profile, preview_dimensions_for_source, probe_video_dimensions_cached,
    probe_video_info, probe_video_info_cancellable, read_process_hwm_kib,
    resolve_preview_dimensions_for_video, AnchorCandidateFrame, PlaybackRssReport, ProxyDecoder,
    ProxyFrame, ProxyFrameWindow, ProxyVideoInfo, StreamingProxyDecoder,
    DEFAULT_PROXY_RING_FRAMES, DEFAULT_PROXY_RING_MAX_BYTES, HD_PREVIEW_MAX_HEIGHT,
    HD_PREVIEW_MAX_WIDTH, PROXY_HEIGHT, PROXY_WIDTH, STREAM_MAX_FORWARD_DRAIN_FRAMES,
};
pub use rain_guide_video::{
    apply_rain_streaks_rgb24, generate_rain_guide_mp4, inject_rain_guide_prompt, RainGuideBase,
    RainGuideConfig, RainGuideResult, DEFAULT_RAIN_ALPHA, DEFAULT_RAIN_GUIDE_FPS,
    DEFAULT_RAIN_GUIDE_HEIGHT, DEFAULT_RAIN_GUIDE_WIDTH, DEFAULT_RAIN_SEED,
    DEFAULT_RAIN_STREAK_COUNT, RAIN_GUIDE_PROMPT_LINE,
};
pub use repair::{
    plan_one_take_repair, plan_one_take_repair_timeline, timeline_to_local_repair_range,
    BridgeWorkflowKind, OneTakeRepairPlan, RepairRequest, RepairStep,
};
pub use ring_buffer::{
    resolve_ledger_frame_path, FrameRingBuffer, DEFAULT_RING_MAX_BYTES, DEFAULT_RING_MAX_FRAMES,
};
pub use seam::{
    apply_rgb_gain_bias, blend_seam_frame, blend_seam_overlap, compute_psnr_db, fit_rgb_gain_bias,
    seam_fade_sequence, verify_seam_boundary, verify_seam_overlap, ColorGainBias, RgbFrame,
    SeamBlendResult, SeamOverlapAccumulator, SeamVerification, SpliceError, DEFAULT_OVERLAP_FRAMES,
    MAX_OVERLAP_FRAMES, MAX_SEAM_LUMA_DRIFT, MAX_SEAM_MOTION_DIVERGENCE, MIN_OVERLAP_FRAMES,
    MIN_SEAM_PSNR_DB,
};
pub use span_splice::{
    splice_repair_candidate_mp4, splice_repair_candidate_mp4_cancellable,
    splice_repair_candidate_mp4_with_options, SpanSpliceRequest, SpanSpliceResult, SpliceBranch,
};
pub use synth_media::{
    accent_rgb_from_seed, synthesize_four_view_sheet_pngs, synthesize_keyframe_png,
    synthesize_repair_bridge_mp4, synthesize_shot_mp4, SpliceResult, SynthSheetPaths,
    SynthTierStyle, SynthVisualSpec,
};
