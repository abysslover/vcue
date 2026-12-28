//! All 6 VCUE assembly failure checks behind the 2-axis / 3-band verdict contract:
//! 1. 4-view gaze/pose alignment (`check_four_view_gaze_pose`)
//! 2. Audio silence floor & video mouth-ROI silence motion (`check_audio_silence_floor`, `check_mouth_roi_silence_motion`)
//! 3. Micro-segment ripple & grid integrity (`check_micro_segment_ripple`)
//! 4. Full-overlap seam verification PSNR/motion/luma (`check_seam_psnr`)
//! 5. ROI crop artifact & `mask == 0` pixel-lock (`check_roi_pixel_lock`)
//! 6. Canon scripture & Era 1 lint (`check_canon_era1`)

use crate::engine::{
    evaluate_time_consecutive_runs, CheckAxis, CheckRecord, CheckVerdict, FrameSpan,
    DEFAULT_FAIL_RUN_FRAMES, DEFAULT_LOOK_RUN_FRAMES, SCHEMA_CHECK_RECORD,
};
use crate::{CheckResult, ERA_NAME_KO};
use serde::{Deserialize, Serialize};
use vcue_audio::lip_gate::{measure_silence_chatter, TimeInterval, MAX_FADE_MS, MIN_FADE_MS};
use vcue_audio::wav::WavAudio;
use vcue_model::{
    AssetBible, ColorSpace, FootnotesConfig, LatentGrid, MicroSegment, OneTakeRepair,
    PronounceConfig, StoryDoc, Timeline,
};
use vcue_splice::laplacian::{verify_pixel_lock, PixelLockReport, RoiMask};
use vcue_splice::seam::{
    ColorGainBias, RgbFrame, SeamVerification, MAX_OVERLAP_FRAMES, MAX_SEAM_LUMA_DRIFT,
    MAX_SEAM_MOTION_DIVERGENCE, MIN_OVERLAP_FRAMES, MIN_SEAM_PSNR_DB,
};
use vcue_text::{check_era1_text, check_story, BibleDoc, TextCheckReport};

fn make_record(
    id: impl Into<String>,
    rule: impl Into<String>,
    target_id: impl Into<String>,
    axis: CheckAxis,
    stat: impl Into<String>,
    value: f64,
    verdict: CheckVerdict,
    show: Option<FrameSpan>,
    tier: impl Into<String>,
    detail: impl Into<String>,
) -> CheckRecord {
    CheckRecord {
        schema: SCHEMA_CHECK_RECORD.to_string(),
        id: id.into(),
        rule: rule.into(),
        target_id: target_id.into(),
        axis,
        dropped: Vec::new(),
        stat: stat.into(),
        value,
        verdict,
        show,
        tier: tier.into(),
        detail: detail.into(),
    }
}

// ---------------------------------------------------------------------------
// Failure 1: 4-View Gaze / Pose Alignment
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GazePoseFrame {
    pub frame: u32,
    /// Observed screen-space gaze direction (`"left"`, `"right"`, `"camera"`, `"away"`).
    pub observed_dir: Option<String>,
    /// Observed head yaw angle in degrees relative to camera.
    pub observed_angle_deg: Option<f64>,
}

pub struct FourViewGazeInput<'a> {
    pub check_id: String,
    pub segment: &'a MicroSegment,
    pub assets: &'a AssetBible,
    pub expected_dir: String,
    pub expected_angle_deg: Option<f64>,
    pub angle_tolerance_deg: Option<f64>,
    pub frames: &'a [GazePoseFrame],
}

fn is_opposite_dir(expected: &str, observed: &str) -> bool {
    let e = expected.trim().to_lowercase();
    let o = observed.trim().to_lowercase();
    (e == "left" && o == "right")
        || (e == "right" && o == "left")
        || (e == "camera" && o == "away")
        || (e == "away" && o == "camera")
}

/// Check 4-view sheet coverage/lock in `AssetBible` + time-axis gaze/pose consecutive runs.
pub fn check_four_view_gaze_pose(input: &FourViewGazeInput<'_>) -> CheckRecord {
    let tol = input.angle_tolerance_deg.unwrap_or(15.0);

    // 1. Verify active canonical views exist and are locked in AssetBible
    let mut missing_views = Vec::new();
    for cid in &input.segment.character_ids {
        match input.assets.character(cid) {
            None => missing_views.push(format!("unknown character '{cid}'")),
            Some(ch) => {
                if input.segment.active_views.is_empty() {
                    missing_views.push(format!("character '{cid}' has no routed active_views"));
                }
                for &ang in &input.segment.active_views {
                    match ch.view(ang) {
                        None => missing_views
                            .push(format!("{cid}: missing view sheet '{}'", ang.as_str())),
                        Some(v) if !v.locked => missing_views
                            .push(format!("{cid}: unlocked view sheet '{}'", ang.as_str())),
                        Some(_) => {}
                    }
                }
            }
        }
    }
    if !missing_views.is_empty() {
        return make_record(
            input.check_id.clone(),
            "four_view_gaze_pose",
            input.segment.id.clone(),
            CheckAxis::Time,
            "missing_view_sheets",
            missing_views.len() as f64,
            CheckVerdict::Fail,
            None,
            "T0",
            missing_views.join("; "),
        );
    }

    // 2. Time-axis gaze/pose check (never drops samples; ignores isolated 1-frame spike only)
    if input.frames.is_empty() {
        return make_record(
            input.check_id.clone(),
            "four_view_gaze_pose",
            input.segment.id.clone(),
            CheckAxis::Time,
            "longest_opposite_run",
            0.0,
            CheckVerdict::Unmeasurable,
            None,
            "T0",
            "no gaze/pose frames provided",
        );
    }

    let mut measurable = 0usize;
    let mut opp = Vec::with_capacity(input.frames.len());
    let mut mag = Vec::with_capacity(input.frames.len());
    let mut nums = Vec::with_capacity(input.frames.len());
    for f in input.frames {
        nums.push(f.frame);
        let mut obs = false;
        let mut is_opp = false;
        let mut is_mag = false;
        if let Some(ref d) = f.observed_dir {
            obs = true;
            if is_opposite_dir(&input.expected_dir, d) {
                is_opp = true;
            } else if !d.eq_ignore_ascii_case(&input.expected_dir) {
                is_mag = true;
            }
        }
        if let (Some(ea), Some(oa)) = (input.expected_angle_deg, f.observed_angle_deg) {
            obs = true;
            if !is_opp && (oa - ea).abs() > tol {
                is_mag = true;
            }
        }
        if obs {
            measurable += 1;
        }
        opp.push(is_opp);
        mag.push(is_mag);
    }

    if measurable == 0 {
        return make_record(
            input.check_id.clone(),
            "four_view_gaze_pose",
            input.segment.id.clone(),
            CheckAxis::Time,
            "longest_opposite_run",
            0.0,
            CheckVerdict::Unmeasurable,
            None,
            "T0",
            "0 measurable gaze frames",
        );
    }

    let opp_run = evaluate_time_consecutive_runs(
        &opp,
        Some(&nums),
        DEFAULT_FAIL_RUN_FRAMES,
        DEFAULT_LOOK_RUN_FRAMES,
    );
    let mag_run = evaluate_time_consecutive_runs(
        &mag,
        Some(&nums),
        DEFAULT_FAIL_RUN_FRAMES,
        DEFAULT_LOOK_RUN_FRAMES,
    );

    let (verdict, val, show, detail) = if opp_run.verdict == CheckVerdict::Fail {
        (
            CheckVerdict::Fail,
            opp_run.longest_run as f64,
            opp_run.show,
            format!("opposite gaze direction for {} consecutive frames", opp_run.longest_run),
        )
    } else if opp_run.verdict == CheckVerdict::Look {
        (
            CheckVerdict::Look,
            opp_run.longest_run as f64,
            opp_run.show,
            format!("opposite gaze direction for {} frames", opp_run.longest_run),
        )
    } else if mag_run.longest_run >= DEFAULT_LOOK_RUN_FRAMES {
        (
            CheckVerdict::Look,
            mag_run.longest_run as f64,
            mag_run.show,
            format!("gaze magnitude drift > {tol:.0} deg for {} frames", mag_run.longest_run),
        )
    } else {
        (
            CheckVerdict::Pass,
            opp_run.longest_run as f64,
            None,
            "4-view sheets locked and gaze/pose aligned".to_string(),
        )
    };

    make_record(
        input.check_id.clone(),
        "four_view_gaze_pose",
        input.segment.id.clone(),
        CheckAxis::Time,
        "longest_opposite_run",
        val,
        verdict,
        show,
        "T0",
        detail,
    )
}

// ---------------------------------------------------------------------------
// Failure 2: Audio Silence Floor (WAV) & Video Mouth-ROI Silence Motion
// ---------------------------------------------------------------------------

pub struct LipGateCheckInput<'a> {
    pub check_id: String,
    pub target_id: String,
    pub audio: &'a WavAudio,
    pub silence_intervals: &'a [TimeInterval],
    pub fade_out_ms: f64,
    pub silence_clamped_flag: bool,
}

/// Verify the **WAV audio silence floor** via `vcue-audio::lip_gate::measure_silence_chatter`
/// and check the 100-150 ms raised-cosine fade-out contract.
///
/// Honest scope: proves WAV silence samples are `0.0`, NOT visual video mouth-ROI lip motion.
/// Use [`check_mouth_roi_silence_motion`] for visual mouth-ROI inspection.
pub fn check_audio_silence_floor(input: &LipGateCheckInput<'_>) -> CheckRecord {
    let mut issues = Vec::new();
    if !input.silence_clamped_flag {
        issues.push("AudioCue.silence_clamped is false".to_string());
    }
    if !(MIN_FADE_MS..=MAX_FADE_MS).contains(&input.fade_out_ms) {
        issues.push(format!(
            "fade_out_ms {:.1} outside [{:.0}, {:.0}] ms",
            input.fade_out_ms, MIN_FADE_MS, MAX_FADE_MS
        ));
    }

    let (peak_abs, nonzero_ratio) =
        measure_silence_chatter(input.audio, input.silence_intervals, 0.0);
    if peak_abs > 0.0 || nonzero_ratio > 0.0 {
        issues.push(format!(
            "non-zero WAV silence floor samples: peak_abs={peak_abs:.6}, nonzero_ratio={:.4}%",
            nonzero_ratio * 100.0
        ));
    }

    let verdict = if issues.is_empty() {
        CheckVerdict::Pass
    } else {
        CheckVerdict::Fail
    };

    make_record(
        input.check_id.clone(),
        "audio_silence_floor",
        input.target_id.clone(),
        CheckAxis::Time,
        "audio_silence_nonzero_ratio",
        nonzero_ratio,
        verdict,
        None,
        "T0",
        if issues.is_empty() {
            "audio silence floor verified (WAV samples 0.0; video mouth ROI motion not measured)"
                .to_string()
        } else {
            issues.join("; ")
        },
    )
}

/// Compatibility wrapper delegating to [`check_audio_silence_floor`].
pub fn check_silence_lip_gating(input: &LipGateCheckInput<'_>) -> CheckRecord {
    check_audio_silence_floor(input)
}

/// Verify visual video mouth-ROI motion deltas during silent intervals.
///
/// Returns [`CheckVerdict::Unmeasurable`] when `mouth_roi_deltas` is empty (never claims
/// visual lip stillness without actual video ROI measurements), [`CheckVerdict::Pass`] when
/// the maximum delta is `<= max_allowed_delta`, and [`CheckVerdict::Fail`] otherwise.
pub fn check_mouth_roi_silence_motion(
    check_id: impl Into<String>,
    target_id: impl Into<String>,
    mouth_roi_deltas: &[f64],
    max_allowed_delta: f64,
) -> CheckRecord {
    if mouth_roi_deltas.is_empty()
        || !max_allowed_delta.is_finite()
        || mouth_roi_deltas.iter().any(|d| !d.is_finite())
    {
        return make_record(
            check_id,
            "mouth_roi_silence_motion",
            target_id,
            CheckAxis::Time,
            "max_mouth_roi_delta",
            0.0,
            CheckVerdict::Unmeasurable,
            None,
            "T0",
            "video mouth ROI silence motion unmeasurable (no valid ROI frame deltas provided)",
        );
    }

    let max_delta = mouth_roi_deltas
        .iter()
        .map(|d| d.abs())
        .fold(0.0_f64, f64::max);
    let (verdict, detail) = if max_delta <= max_allowed_delta {
        (
            CheckVerdict::Pass,
            format!(
                "video mouth ROI silence motion within threshold (max_delta={max_delta:.4} <= {max_allowed_delta:.4})"
            ),
        )
    } else {
        (
            CheckVerdict::Fail,
            format!(
                "video mouth ROI silence motion exceeded threshold (max_delta={max_delta:.4} > {max_allowed_delta:.4})"
            ),
        )
    };

    make_record(
        check_id,
        "mouth_roi_silence_motion",
        target_id,
        CheckAxis::Time,
        "max_mouth_roi_delta",
        max_delta,
        verdict,
        None,
        "T0",
        detail,
    )
}

// ---------------------------------------------------------------------------
// Failure 3: Micro-Segment Ripple & Latent Grid Integrity
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RippleIntegrityOutput {
    pub record: CheckRecord,
    pub issues: Vec<String>,
}

fn is_valid_latent_grid(grid: LatentGrid, frames: u32) -> bool {
    match grid {
        LatentGrid::H3 => frames >= 5 && (frames - 5) % 17 == 0,
        LatentGrid::Wan => frames >= 1 && (frames - 1) % 4 == 0,
    }
}

/// Verify micro-segment ripple continuity, latent grid snap (`17k+5` H3 / `4k+1` Wan),
/// +9 head-trim coverage, BT.709 color space, and Audio-First cue duration coverage.
pub fn check_micro_segment_ripple(
    check_id: impl Into<String>,
    timeline: &Timeline,
) -> RippleIntegrityOutput {
    let mut issues = Vec::new();
    let fps = timeline.fps.max(1);

    if timeline.color_space != ColorSpace::Bt709 {
        issues.push("timeline color_space must be bt709".to_string());
    }

    let mut sorted: Vec<&MicroSegment> = timeline.segments.iter().collect();
    sorted.sort_by_key(|s| (s.order, s.start_frame));

    let mut expected_start = 0u32;
    for seg in &sorted {
        if seg.duration_frames == 0 {
            issues.push(format!("{}: duration_frames must be > 0", seg.id));
        }
        if seg.start_frame != expected_start {
            issues.push(format!(
                "{}: ripple gap/overlap (start_frame={}, expected={expected_start})",
                seg.id, seg.start_frame
            ));
        }
        expected_start = seg.start_frame.saturating_add(seg.duration_frames);

        if !is_valid_latent_grid(seg.grid, seg.render_frames) {
            issues.push(format!(
                "{}: render_frames={} violates {:?} latent grid",
                seg.id, seg.render_frames, seg.grid
            ));
        }
        let min_render = seg.duration_frames.saturating_add(seg.head_trim_frames);
        if seg.render_frames < min_render {
            issues.push(format!(
                "{}: render_frames={} < duration({}) + head_trim({})",
                seg.id, seg.render_frames, seg.duration_frames, seg.head_trim_frames
            ));
        }
        if seg.color_space != ColorSpace::Bt709 {
            issues.push(format!("{}: color_space must be bt709", seg.id));
        }

        // Verify audio cues referenced by segment fit inside segment duration
        for cue_id in &seg.audio_cue_ids {
            if let Some(cue) = timeline.audio_cues.iter().find(|c| &c.id == cue_id) {
                let needed_frames = ((cue.duration_ms() as f64 / 1000.0) * fps as f64).ceil() as u32;
                if seg.duration_frames < needed_frames {
                    issues.push(format!(
                        "{}: duration_frames={} shorter than audio cue '{}' ({needed_frames}f)",
                        seg.id, seg.duration_frames, cue.id
                    ));
                }
            } else {
                issues.push(format!("{}: references unknown audio cue '{cue_id}'", seg.id));
            }
        }
    }

    let verdict = if issues.is_empty() {
        CheckVerdict::Pass
    } else {
        CheckVerdict::Fail
    };
    let record = make_record(
        check_id,
        "ripple_integrity",
        timeline.id.clone(),
        CheckAxis::Time,
        "ripple_issues",
        issues.len() as f64,
        verdict,
        None,
        "T0",
        if issues.is_empty() {
            "contiguous micro-segment ripple and latent grids verified".to_string()
        } else {
            issues.join("; ")
        },
    );
    RippleIntegrityOutput { record, issues }
}

// ---------------------------------------------------------------------------
// Failure 4: Seam PSNR >= 38 dB (One-Take Frame-Anchored Repair)
// ---------------------------------------------------------------------------

pub struct SeamPsnrInput<'a> {
    pub check_id: String,
    pub repair: &'a OneTakeRepair,
    pub verification: Option<&'a SeamVerification>,
    pub look_margin_db: Option<f64>,
}

/// Verify one-take splice seam boundary PSNR >= 38.0 dB and overlap in 15..=17 frames.
pub fn check_seam_psnr(input: &SeamPsnrInput<'_>) -> CheckRecord {
    let look_band_top = MIN_SEAM_PSNR_DB + input.look_margin_db.unwrap_or(2.0);
    let overlap = input
        .verification
        .map(|v| v.overlap_frames)
        .unwrap_or(input.repair.overlap_frames as usize);

    if !(MIN_OVERLAP_FRAMES..=MAX_OVERLAP_FRAMES).contains(&overlap) {
        return make_record(
            input.check_id.clone(),
            "seam_psnr",
            input.repair.segment_id.clone(),
            CheckAxis::Time,
            "overlap_frames",
            overlap as f64,
            CheckVerdict::Fail,
            Some(FrameSpan {
                from: input.repair.splice_span[0],
                to: input.repair.splice_span[1],
            }),
            "T0",
            format!("overlap_frames={overlap} outside 15..=17"),
        );
    }

    let psnr = input
        .verification
        .map(|v| v.min_overlap_psnr_db)
        .or(input.repair.seam_psnr_db);

    let Some(psnr_db) = psnr else {
        return make_record(
            input.check_id.clone(),
            "seam_psnr",
            input.repair.segment_id.clone(),
            CheckAxis::Time,
            "seam_psnr_db",
            0.0,
            CheckVerdict::Unmeasurable,
            Some(FrameSpan {
                from: input.repair.splice_span[0],
                to: input.repair.splice_span[1],
            }),
            "T0",
            "missing seam PSNR measurement",
        );
    };

    let (verdict, detail) = if let Some(v) = input.verification {
        if !v.passed || psnr_db < MIN_SEAM_PSNR_DB {
            (
                CheckVerdict::Fail,
                format!(
                    "seam overlap verification failed: min_psnr={psnr_db:.2} dB (min {MIN_SEAM_PSNR_DB:.1} dB), motion_div={:.2} (max {MAX_SEAM_MOTION_DIVERGENCE:.1}), luma_drift={:.2} (max {MAX_SEAM_LUMA_DRIFT:.1})",
                    v.max_motion_divergence, v.max_luma_drift
                ),
            )
        } else if psnr_db < look_band_top {
            (
                CheckVerdict::Look,
                format!(
                    "seam overlap marginal: min_psnr={psnr_db:.2} dB (mean {:.2} dB), motion_div={:.2}, luma_drift={:.2}",
                    v.mean_overlap_psnr_db, v.max_motion_divergence, v.max_luma_drift
                ),
            )
        } else {
            (
                CheckVerdict::Pass,
                format!(
                    "seam overlap verified: min_psnr={psnr_db:.2} dB (mean {:.2} dB), motion_div={:.2}, luma_drift={:.2}",
                    v.mean_overlap_psnr_db, v.max_motion_divergence, v.max_luma_drift
                ),
            )
        }
    } else if psnr_db < MIN_SEAM_PSNR_DB {
        (
            CheckVerdict::Fail,
            format!("matched seam PSNR={psnr_db:.2} dB (min {MIN_SEAM_PSNR_DB:.1} dB)"),
        )
    } else if psnr_db < look_band_top {
        (
            CheckVerdict::Look,
            format!("matched seam PSNR={psnr_db:.2} dB (min {MIN_SEAM_PSNR_DB:.1} dB)"),
        )
    } else {
        (
            CheckVerdict::Pass,
            format!("matched seam PSNR={psnr_db:.2} dB (min {MIN_SEAM_PSNR_DB:.1} dB)"),
        )
    };

    make_record(
        input.check_id.clone(),
        "seam_psnr",
        input.repair.segment_id.clone(),
        CheckAxis::Time,
        "seam_psnr_db",
        if psnr_db.is_finite() { psnr_db } else { 99.0 },
        verdict,
        if verdict == CheckVerdict::Pass {
            None
        } else {
            Some(FrameSpan {
                from: input.repair.splice_span[0],
                to: input.repair.splice_span[1],
            })
        },
        "T0",
        detail,
    )
}

// ---------------------------------------------------------------------------
// Failure 5: ROI Crop Artifact & Bit-Exact `mask == 0` Pixel-Lock
// ---------------------------------------------------------------------------

pub struct RoiPixelLockInput<'a> {
    pub check_id: String,
    pub target_id: String,
    pub base: &'a RgbFrame,
    pub composited: &'a RgbFrame,
    pub mask: &'a RoiMask,
    pub donut_ring_pixels: usize,
    pub donut_gain_bias: ColorGainBias,
}

/// Verify bit-exact `mask == 0` pixel lock via `vcue-splice::laplacian::verify_pixel_lock`.
pub fn check_roi_pixel_lock(
    input: &RoiPixelLockInput<'_>,
) -> CheckResult<(CheckRecord, PixelLockReport)> {
    let report = verify_pixel_lock(
        input.base,
        input.composited,
        input.mask,
        input.donut_ring_pixels,
        input.donut_gain_bias,
    )?;

    let verdict = if report.passed {
        CheckVerdict::Pass
    } else {
        CheckVerdict::Fail
    };

    let record = make_record(
        input.check_id.clone(),
        "roi_pixel_lock",
        input.target_id.clone(),
        CheckAxis::Time,
        "locked_changed_pixels",
        report.locked_changed_pixels as f64,
        verdict,
        None,
        "T0",
        if report.passed {
            format!(
                "mask==0 bit-exact pixel lock verified ({} locked px, 0 changed)",
                report.locked_pixels
            )
        } else {
            format!(
                "mask==0 pixel lock broken: {} of {} locked pixels modified",
                report.locked_changed_pixels, report.locked_pixels
            )
        },
    );

    Ok((record, report))
}

// ---------------------------------------------------------------------------
// Failure 6: Canon Scripture & Era 1 Lint (`vcue-text`)
// ---------------------------------------------------------------------------

pub struct CanonEra1Input<'a> {
    pub check_id: String,
    pub target_id: String,
    pub story: &'a StoryDoc,
    pub krv_doc: &'a BibleDoc,
    pub web_doc: Option<&'a BibleDoc>,
    pub footnotes: &'a FootnotesConfig,
    pub pronounce: &'a PronounceConfig,
    pub extra_prompts: &'a [String],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanonEra1Output {
    pub record: CheckRecord,
    pub story_report: TextCheckReport,
    pub prompt_hits: Vec<String>,
}

/// Delegate canon KRV/WEB/TTS/Era 1 verification to `vcue-text`, enforcing unified era name
/// `"신석기 후기 한국"` and positive-only Era 1 prompts.
pub fn check_canon_era1(input: &CanonEra1Input<'_>) -> CanonEra1Output {
    let story_report = check_story(
        input.story,
        input.krv_doc,
        input.web_doc,
        input.footnotes,
        input.pronounce,
    );

    let mut prompt_hits = Vec::new();
    let era_l = input.story.era_ko.to_lowercase();
    if era_l.contains("bronze") || input.story.era_ko.contains("청동기") {
        prompt_hits.push(format!(
            "story.era_ko '{}' must be unified '{}'",
            input.story.era_ko, ERA_NAME_KO
        ));
    }
    for p in input.extra_prompts {
        prompt_hits.extend(check_era1_text(p, true));
    }

    let total_errors = story_report.findings.len() + prompt_hits.len();
    let verdict = if total_errors == 0 {
        CheckVerdict::Pass
    } else {
        CheckVerdict::Fail
    };

    let record = make_record(
        input.check_id.clone(),
        "canon.era1",
        input.target_id.clone(),
        CheckAxis::Repeat,
        "canon_era1_errors",
        total_errors as f64,
        verdict,
        None,
        "T0",
        if total_errors == 0 {
            format!("canon KRV/WEB + Era 1 ({ERA_NAME_KO}) verified")
        } else {
            format!("{total_errors} canon/Era 1 finding(s)")
        },
    );

    CanonEra1Output {
        record,
        story_report,
        prompt_hits,
    }
}
