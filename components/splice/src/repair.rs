use crate::seam::{DEFAULT_OVERLAP_FRAMES, MAX_OVERLAP_FRAMES, MIN_OVERLAP_FRAMES, SpliceError};
use serde::{Deserialize, Serialize};
use vcue_grid::{render_frames_with_head_trim, DEFAULT_HEAD_TRIM};
use vcue_model::{LatentGrid, MicroSegment, OneTakeRepair, RoiBox};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BridgeWorkflowKind {
    /// First-Last-Frame-to-Video one-take bridge (preferred for clean anchor-to-anchor replacement).
    Flf2v,
    /// Multi-frame guided bridge for complex motion trajectories.
    Multiframe,
    /// VACE conditioned bridge.
    Vace,
}

/// Repair request for a single micro-segment.
///
/// Coordinate contract:
/// - For [`plan_one_take_repair`], `defect_start_frame` and `defect_end_frame` are
///   **segment-local** frame indices in `[0, segment.duration_frames]`.
/// - For [`plan_one_take_repair_timeline`], `defect_start_frame` and `defect_end_frame` are
///   **timeline-absolute** frame indices in
///   `[segment.start_frame ..= segment.start_frame + segment.duration_frames]`, which are
///   converted into segment-local coordinates via [`timeline_to_local_repair_range`].
/// - All output frame fields on `OneTakeRepair` (`prior_clean_frame`, `next_keyframe`,
///   `splice_span`) are always **segment-local** frames in `[0, segment.duration_frames)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RepairRequest {
    pub repair_id: String,
    /// Defect range start frame (segment-local for [`plan_one_take_repair`];
    /// timeline-absolute for [`plan_one_take_repair_timeline`]).
    pub defect_start_frame: u32,
    /// Defect range end frame, exclusive/upper bound (segment-local for [`plan_one_take_repair`];
    /// timeline-absolute for [`plan_one_take_repair_timeline`]).
    pub defect_end_frame: u32,
    pub anchor_margin_frames: u32,
    pub overlap_frames: u32,
    pub bridge_workflow: BridgeWorkflowKind,
    pub roi_crop: Option<RoiBox>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RepairStep {
    pub step_index: u8,
    pub action: String,
    pub detail: String,
}

/// Complete Genesis One-Take Frame-Anchored Repair plan ready for worker execution and PNG ledger splice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OneTakeRepairPlan {
    pub repair_record: OneTakeRepair,
    pub bridge_workflow: BridgeWorkflowKind,
    pub grid: LatentGrid,
    pub bridge_content_frames: u32,
    pub bridge_render_frames: u32,
    pub head_trim_frames: u32,
    pub steps: Vec<RepairStep>,
}

/// Convert a **timeline-absolute** defect frame range (`[timeline_start, timeline_end]`)
/// into **segment-local** coordinates (`[0, segment.duration_frames]`) for `segment`.
///
/// Valid timeline bounds are `[segment.start_frame ..= segment.start_frame + segment.duration_frames]`,
/// with `timeline_end > timeline_start`.
pub fn timeline_to_local_repair_range(
    segment: &MicroSegment,
    timeline_start: u32,
    timeline_end: u32,
) -> Result<(u32, u32), SpliceError> {
    let seg_start = segment.start_frame;
    let seg_end = segment.start_frame.saturating_add(segment.duration_frames);
    if timeline_end <= timeline_start {
        return Err(SpliceError::InvalidRepairRange(format!(
            "timeline defect_end_frame ({timeline_end}) must exceed timeline defect_start_frame ({timeline_start}) for segment '{}' (timeline span [{seg_start}..={seg_end}])",
            segment.id
        )));
    }
    if timeline_start < seg_start || timeline_end > seg_end {
        return Err(SpliceError::InvalidRepairRange(format!(
            "timeline range [{timeline_start}..{timeline_end}] is outside segment '{}' timeline span [{seg_start}..={seg_end}] (duration {} frames)",
            segment.id, segment.duration_frames
        )));
    }
    Ok((timeline_start - seg_start, timeline_end - seg_start))
}

/// Plan a Genesis One-Take Frame-Anchored Repair from **timeline-absolute** defect frames
/// in `req.defect_start_frame..req.defect_end_frame`.
///
/// Converts timeline coordinates into segment-local coordinates via
/// [`timeline_to_local_repair_range`] and delegates to [`plan_one_take_repair`].
/// The resulting `OneTakeRepair` record (`prior_clean_frame`, `next_keyframe`, `splice_span`)
/// uses **segment-local** frame indices matching the segment's PNG ledger.
pub fn plan_one_take_repair_timeline(
    segment: &MicroSegment,
    req: &RepairRequest,
) -> Result<OneTakeRepairPlan, SpliceError> {
    let (local_start, local_end) =
        timeline_to_local_repair_range(segment, req.defect_start_frame, req.defect_end_frame)?;
    let mut local_req = req.clone();
    local_req.defect_start_frame = local_start;
    local_req.defect_end_frame = local_end;
    plan_one_take_repair(segment, &local_req)
}

/// Plan a Genesis One-Take Frame-Anchored Repair on a micro-segment's lossless BT.709 PNG ledger:
///
/// Coordinate contract: `req.defect_start_frame` and `req.defect_end_frame` MUST be
/// **segment-local** frames in `[0, segment.duration_frames]`, and all produced anchor/span
/// fields (`prior_clean_frame`, `next_keyframe`, `splice_span`) are **segment-local** frames.
/// For timeline-absolute defect frames, call [`plan_one_take_repair_timeline`].
///
/// Steps:
/// 1. Extract clean `prior_clean_frame` before the defect
/// 2. Queue `next_keyframe` generation after the defect
/// 3. Queue first-to-last bridge one-take video snapped to the segment's latent grid (`17k+5` H3 / `4k+1` Wan) + head trim
/// 4. Splice onto lossless BT.709 PNG ledger with 15-17f overlap Gain/Bias Seam-Fade (PSNR >= 38 dB).
pub fn plan_one_take_repair(
    segment: &MicroSegment,
    req: &RepairRequest,
) -> Result<OneTakeRepairPlan, SpliceError> {
    let overlap = if req.overlap_frames == 0 {
        DEFAULT_OVERLAP_FRAMES as u32
    } else {
        req.overlap_frames
    };
    if !(MIN_OVERLAP_FRAMES as u32..=MAX_OVERLAP_FRAMES as u32).contains(&overlap) {
        return Err(SpliceError::InvalidOverlap(overlap as usize));
    }
    let seg_end = segment.start_frame.saturating_add(segment.duration_frames);
    if req.defect_end_frame <= req.defect_start_frame {
        return Err(SpliceError::InvalidRepairRange(format!(
            "segment-local defect_end_frame ({}) must exceed defect_start_frame ({}) for segment '{}' (local span [0..={}], timeline span [{}..={}])",
            req.defect_end_frame,
            req.defect_start_frame,
            segment.id,
            segment.duration_frames,
            segment.start_frame,
            seg_end
        )));
    }
    if req.defect_end_frame > segment.duration_frames {
        return Err(SpliceError::InvalidRepairRange(format!(
            "segment-local defect_end_frame ({}) exceeds segment '{}' duration ({}); expected segment-local range within [0..={}] (timeline span [{}..={}]; use plan_one_take_repair_timeline for timeline-absolute frames)",
            req.defect_end_frame,
            segment.id,
            segment.duration_frames,
            segment.duration_frames,
            segment.start_frame,
            seg_end
        )));
    }

    let margin = req.anchor_margin_frames.max(2);
    let prior_clean_frame = req.defect_start_frame.saturating_sub(margin);
    let next_keyframe = req
        .defect_end_frame
        .saturating_add(margin)
        .min(segment.duration_frames.saturating_sub(1));

    let span_frames = next_keyframe
        .saturating_sub(prior_clean_frame)
        .saturating_add(1)
        .max(overlap);
    let bridge_content_frames = span_frames.saturating_add(overlap);
    let head_trim = if segment.head_trim_frames == 0 {
        DEFAULT_HEAD_TRIM
    } else {
        segment.head_trim_frames
    };
    let bridge_render_frames =
        render_frames_with_head_trim(bridge_content_frames, head_trim, segment.grid);

    let ledger_dir = segment
        .png_ledger_dir
        .as_deref()
        .unwrap_or("ledger/bt709_png");
    let prior_clean_png = format!("{}/frame_{:06}.png", ledger_dir, prior_clean_frame);
    let next_keyframe_png = format!(
        "{}/repair_{}_next_kf_{:06}.png",
        ledger_dir, req.repair_id, next_keyframe
    );

    let repair_record = OneTakeRepair {
        id: req.repair_id.clone(),
        segment_id: segment.id.clone(),
        prior_clean_frame,
        prior_clean_png: prior_clean_png.clone(),
        next_keyframe,
        next_keyframe_png: next_keyframe_png.clone(),
        bridge_take: None,
        splice_span: [prior_clean_frame, next_keyframe],
        overlap_frames: overlap,
        seam_psnr_db: None,
        roi_crop: req.roi_crop,
        reason: req.reason.clone(),
    };

    let steps = vec![
        RepairStep {
            step_index: 1,
            action: "extract_prior_clean_frame".to_string(),
            detail: format!("anchor clean BT.709 PNG frame {} -> {}", prior_clean_frame, prior_clean_png),
        },
        RepairStep {
            step_index: 2,
            action: "queue_next_keyframe".to_string(),
            detail: format!("generate next keyframe at frame {} -> {}", next_keyframe, next_keyframe_png),
        },
        RepairStep {
            step_index: 3,
            action: "queue_bridge_one_take".to_string(),
            detail: format!(
                "render {:?} bridge ({} content frames, {} render frames on {:?} grid, +{} head trim)",
                req.bridge_workflow, bridge_content_frames, bridge_render_frames, segment.grid, head_trim
            ),
        },
        RepairStep {
            step_index: 4,
            action: "splice_bt709_ledger_seam_fade".to_string(),
            detail: format!(
                "splice span [{}..={}] with {}f overlap RGB Gain/Bias Seam-Fade (PSNR >= 38 dB)",
                prior_clean_frame, next_keyframe, overlap
            ),
        },
    ];

    Ok(OneTakeRepairPlan {
        repair_record,
        bridge_workflow: req.bridge_workflow,
        grid: segment.grid,
        bridge_content_frames,
        bridge_render_frames,
        head_trim_frames: head_trim,
        steps,
    })
}
