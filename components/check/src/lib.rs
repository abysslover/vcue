pub mod engine;
pub mod rules;

pub const ERA_NAME_KO: &str = "신석기 후기 한국";

#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    #[error("time-axis invariant violated: {0}")]
    TimeAxisDropForbidden(String),
    #[error("invalid check input: {0}")]
    InvalidInput(String),
    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("splice verification error: {0}")]
    Splice(#[from] vcue_splice::seam::SpliceError),
}

pub type CheckResult<T> = Result<T, CheckError>;

pub use engine::{
    evaluate_repeat_scores, evaluate_repeat_votes, evaluate_time_consecutive_runs,
    filter_isolated_single_frame_spikes, gate_is_clear, parse_check_record, rank_and_fold,
    severity_rank, validate_check_record, CheckAxis, CheckRecord, CheckVerdict, FoldedReviewQueue,
    FrameSpan, RepeatEvaluation, ReviewItem, TimeRunEvaluation, VoteEvaluation, VotePolicy,
    DEFAULT_FAIL_RUN_FRAMES, DEFAULT_LOOK_RUN_FRAMES, DEFAULT_REGULAR_REVIEW_CAP,
    SCHEMA_CHECK_RECORD,
};
pub use rules::{
    check_audio_silence_floor, check_canon_era1, check_four_view_gaze_pose,
    check_micro_segment_ripple, check_mouth_roi_silence_motion, check_roi_pixel_lock,
    check_seam_psnr, check_silence_lip_gating, CanonEra1Input, CanonEra1Output, FourViewGazeInput,
    GazePoseFrame, LipGateCheckInput, RippleIntegrityOutput, RoiPixelLockInput, SeamPsnrInput,
};
