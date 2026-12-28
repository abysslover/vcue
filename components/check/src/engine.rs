//! Two-axis / three-band contract verdict engine, severity ranking, folding, and gates.

use crate::{CheckError, CheckResult};
use serde::{Deserialize, Serialize};

pub const SCHEMA_CHECK_RECORD: &str = "vcue.check/v1";
pub const DEFAULT_REGULAR_REVIEW_CAP: usize = 5;
pub const DEFAULT_FAIL_RUN_FRAMES: usize = 6;
pub const DEFAULT_LOOK_RUN_FRAMES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckAxis {
    Time,
    Repeat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckVerdict {
    Pass,
    Look,
    Fail,
    Unmeasurable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrameSpan {
    pub from: u32,
    pub to: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckRecordRaw {
    schema: String,
    id: String,
    rule: String,
    target_id: String,
    axis: CheckAxis,
    #[serde(default)]
    dropped: Vec<serde_json::Value>,
    stat: String,
    value: f64,
    verdict: CheckVerdict,
    #[serde(default)]
    show: Option<FrameSpan>,
    tier: String,
    #[serde(default)]
    detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "CheckRecordRaw")]
pub struct CheckRecord {
    pub schema: String,
    pub id: String,
    pub rule: String,
    pub target_id: String,
    pub axis: CheckAxis,
    pub dropped: Vec<serde_json::Value>,
    pub stat: String,
    pub value: f64,
    pub verdict: CheckVerdict,
    pub show: Option<FrameSpan>,
    pub tier: String,
    pub detail: String,
}

impl TryFrom<CheckRecordRaw> for CheckRecord {
    type Error = String;

    fn try_from(raw: CheckRecordRaw) -> Result<Self, Self::Error> {
        if raw.axis == CheckAxis::Time && !raw.dropped.is_empty() {
            return Err(format!(
                "check '{}': axis=time forbids dropping samples (got {})",
                raw.id,
                raw.dropped.len()
            ));
        }
        Ok(Self {
            schema: raw.schema,
            id: raw.id,
            rule: raw.rule,
            target_id: raw.target_id,
            axis: raw.axis,
            dropped: raw.dropped,
            stat: raw.stat,
            value: raw.value,
            verdict: raw.verdict,
            show: raw.show,
            tier: raw.tier,
            detail: raw.detail,
        })
    }
}

pub fn parse_check_record(raw: &str) -> CheckResult<CheckRecord> {
    let rec: CheckRecord = serde_json::from_str(raw)?;
    validate_check_record(&rec)?;
    Ok(rec)
}

pub fn validate_check_record(rec: &CheckRecord) -> CheckResult<()> {
    if rec.axis == CheckAxis::Time && !rec.dropped.is_empty() {
        return Err(CheckError::TimeAxisDropForbidden(format!(
            "check '{}' has axis=time with {} dropped item(s)",
            rec.id,
            rec.dropped.len()
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Repeat Axis: Outlier-dropped mean (>=3) & Never-drop yes votes (era/exposure)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RepeatEvaluation {
    pub mean: f64,
    pub dropped_index: Option<usize>,
    pub dropped_value: Option<f64>,
    pub verdict: CheckVerdict,
}

pub fn evaluate_repeat_scores(
    samples: &[f64],
    higher_is_better: bool,
    pass_threshold: f64,
    look_threshold: f64,
) -> RepeatEvaluation {
    if samples.is_empty() || samples.iter().any(|v| !v.is_finite()) {
        return RepeatEvaluation {
            mean: 0.0,
            dropped_index: None,
            dropped_value: None,
            verdict: CheckVerdict::Unmeasurable,
        };
    }

    let (mean, dropped_index, dropped_value) = if samples.len() >= 3 {
        let worst = if higher_is_better {
            samples
                .iter()
                .enumerate()
                .min_by(|a, b| a.1.total_cmp(b.1))
                .map(|(i, _)| i)
                .unwrap()
        } else {
            samples
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .map(|(i, _)| i)
                .unwrap()
        };
        let sum: f64 = samples
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != worst)
            .map(|(_, &v)| v)
            .sum();
        (sum / (samples.len() - 1) as f64, Some(worst), Some(samples[worst]))
    } else {
        (samples.iter().sum::<f64>() / samples.len() as f64, None, None)
    };

    let verdict = if higher_is_better {
        if mean >= pass_threshold {
            CheckVerdict::Pass
        } else if mean >= look_threshold {
            CheckVerdict::Look
        } else {
            CheckVerdict::Fail
        }
    } else if mean <= pass_threshold {
        CheckVerdict::Pass
    } else if mean <= look_threshold {
        CheckVerdict::Look
    } else {
        CheckVerdict::Fail
    };

    RepeatEvaluation {
        mean,
        dropped_index,
        dropped_value,
        verdict,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VotePolicy {
    NeverDropYesEscalateT2,
    MajorityTwoOfThree,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoteEvaluation {
    pub yes_count: usize,
    pub total_votes: usize,
    pub dropped: Vec<usize>,
    pub escalate_t2: bool,
    pub tier: String,
    pub verdict: CheckVerdict,
}

pub fn evaluate_repeat_votes(votes: &[bool], policy: VotePolicy) -> VoteEvaluation {
    if votes.is_empty() {
        return VoteEvaluation {
            yes_count: 0,
            total_votes: 0,
            dropped: Vec::new(),
            escalate_t2: false,
            tier: "T1".to_string(),
            verdict: CheckVerdict::Unmeasurable,
        };
    }
    let yes_count = votes.iter().filter(|&&v| v).count();
    match policy {
        VotePolicy::NeverDropYesEscalateT2 => {
            if yes_count == 0 {
                VoteEvaluation {
                    yes_count: 0,
                    total_votes: votes.len(),
                    dropped: Vec::new(),
                    escalate_t2: false,
                    tier: "T1".to_string(),
                    verdict: CheckVerdict::Pass,
                }
            } else {
                VoteEvaluation {
                    yes_count,
                    total_votes: votes.len(),
                    dropped: Vec::new(),
                    escalate_t2: true,
                    tier: "T2".to_string(),
                    verdict: if yes_count >= 2 {
                        CheckVerdict::Fail
                    } else {
                        CheckVerdict::Look
                    },
                }
            }
        }
        VotePolicy::MajorityTwoOfThree => VoteEvaluation {
            yes_count,
            total_votes: votes.len(),
            dropped: Vec::new(),
            escalate_t2: yes_count == 1,
            tier: "T1".to_string(),
            verdict: if yes_count >= 2 {
                CheckVerdict::Fail
            } else if yes_count == 1 {
                CheckVerdict::Look
            } else {
                CheckVerdict::Pass
            },
        },
    }
}

// ---------------------------------------------------------------------------
// Time Axis: Never drops samples; ignores isolated 1-frame spikes only
// ---------------------------------------------------------------------------

pub fn filter_isolated_single_frame_spikes(failing: &[bool]) -> Vec<bool> {
    let n = failing.len();
    let mut out = failing.to_vec();
    for i in 1..n.saturating_sub(1) {
        if failing[i] && !failing[i - 1] && !failing[i + 1] {
            out[i] = false;
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeRunEvaluation {
    pub longest_run: usize,
    pub ignored_spikes: usize,
    pub show: Option<FrameSpan>,
    pub verdict: CheckVerdict,
}

pub fn evaluate_time_consecutive_runs(
    failing: &[bool],
    frame_numbers: Option<&[u32]>,
    fail_run_len: usize,
    look_run_len: usize,
) -> TimeRunEvaluation {
    if failing.is_empty() {
        return TimeRunEvaluation {
            longest_run: 0,
            ignored_spikes: 0,
            show: None,
            verdict: CheckVerdict::Unmeasurable,
        };
    }

    let clean = filter_isolated_single_frame_spikes(failing);
    let ignored_spikes = failing
        .iter()
        .zip(clean.iter())
        .filter(|(&raw, &c)| raw && !c)
        .count();

    let (mut best_len, mut best_start, mut cur_len, mut cur_start) = (0usize, 0usize, 0usize, 0usize);
    for (idx, &is_fail) in clean.iter().enumerate() {
        if is_fail {
            if cur_len == 0 {
                cur_start = idx;
            }
            cur_len += 1;
            if cur_len > best_len {
                best_len = cur_len;
                best_start = cur_start;
            }
        } else {
            cur_len = 0;
        }
    }

    let verdict = if best_len >= fail_run_len {
        CheckVerdict::Fail
    } else if best_len >= look_run_len {
        CheckVerdict::Look
    } else {
        CheckVerdict::Pass
    };

    let show = if best_len > 0 && verdict != CheckVerdict::Pass {
        let from = frame_numbers
            .and_then(|f| f.get(best_start).copied())
            .unwrap_or(best_start as u32);
        let end_idx = best_start + best_len - 1;
        let to = frame_numbers
            .and_then(|f| f.get(end_idx).copied())
            .map(|v| v + 1)
            .unwrap_or((best_start + best_len) as u32);
        Some(FrameSpan { from, to })
    } else {
        None
    };

    TimeRunEvaluation {
        longest_run: best_len,
        ignored_spikes,
        show,
        verdict,
    }
}

// ---------------------------------------------------------------------------
// Severity Ranking, must_review Non-Folding, and Stage Gate
// ---------------------------------------------------------------------------

/// 8-tier severity priority order (1 = highest, 8 = lowest).
pub fn severity_rank(rule: &str) -> u8 {
    let lower = rule.trim().to_lowercase();
    if lower.split('.').any(|s| s == "exposure")
        || lower == "scripture"
        || lower.starts_with("scripture.")
        || lower == "canon"
        || lower.starts_with("canon.")
    {
        return 1;
    }
    if lower == "era" || lower.starts_with("era.") {
        return 2;
    }
    if lower == "seam_psnr"
        || lower.starts_with("seam")
        || lower == "roi_pixel_lock"
        || lower.starts_with("roi")
        || lower == "popin"
        || lower == "steady"
    {
        return 3;
    }
    if lower == "silence_lip_gating"
        || lower == "audio_silence_floor"
        || lower == "mouth_roi_silence_motion"
        || lower.starts_with("lips")
        || lower.starts_with("lip_gate")
        || lower.starts_with("mouth_roi")
    {
        return 4;
    }
    if lower == "ripple_integrity"
        || lower.starts_with("ripple")
        || lower == "continuity"
        || lower.starts_with("continuity.")
    {
        return 5;
    }
    if lower == "four_view_gaze_pose"
        || lower.starts_with("gaze")
        || lower.starts_with("four_view")
    {
        return 6;
    }
    if lower == "face" || lower.starts_with("face.") {
        return 7;
    }
    8
}

fn verdict_urgency(v: CheckVerdict) -> u8 {
    match v {
        CheckVerdict::Fail => 0,
        CheckVerdict::Unmeasurable => 1,
        CheckVerdict::Look => 2,
        CheckVerdict::Pass => 3,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewItem {
    pub record: CheckRecord,
    pub must_review: bool,
    pub excepted: bool,
    pub closed_reason: Option<String>,
}

impl ReviewItem {
    pub fn open(record: CheckRecord, must_review: bool) -> Self {
        Self {
            record,
            must_review,
            excepted: false,
            closed_reason: None,
        }
    }

    pub fn is_open(&self) -> bool {
        if self.record.verdict == CheckVerdict::Pass || self.excepted {
            return false;
        }
        if let Some(ref r) = self.closed_reason {
            if !r.trim().is_empty() {
                return false;
            }
        }
        true
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FoldedReviewQueue {
    pub must_review_items: Vec<ReviewItem>,
    pub visible_regular_items: Vec<ReviewItem>,
    pub folded_items: Vec<ReviewItem>,
    pub total_open: usize,
}

/// Sort open items by 8-tier severity; keep ALL `must_review` items unfolded at top;
/// cap regular items at `regular_cap` (default 5).
pub fn rank_and_fold(items: &[ReviewItem], regular_cap: usize) -> FoldedReviewQueue {
    let mut open: Vec<ReviewItem> = items.iter().filter(|i| i.is_open()).cloned().collect();
    open.sort_by(|a, b| {
        severity_rank(&a.record.rule)
            .cmp(&severity_rank(&b.record.rule))
            .then_with(|| verdict_urgency(a.record.verdict).cmp(&verdict_urgency(b.record.verdict)))
            .then_with(|| a.record.target_id.cmp(&b.record.target_id))
            .then_with(|| a.record.rule.cmp(&b.record.rule))
            .then_with(|| a.record.id.cmp(&b.record.id))
    });

    let mut must_review_items = Vec::new();
    let mut regular = Vec::new();
    for it in open {
        if it.must_review {
            must_review_items.push(it);
        } else {
            regular.push(it);
        }
    }

    let split = regular.len().min(regular_cap);
    let folded_items = regular.split_off(split);
    let visible_regular_items = regular;
    let total_open = must_review_items.len() + visible_regular_items.len() + folded_items.len();

    FoldedReviewQueue {
        must_review_items,
        visible_regular_items,
        folded_items,
        total_open,
    }
}

pub fn gate_is_clear(items: &[ReviewItem]) -> bool {
    let q = rank_and_fold(items, DEFAULT_REGULAR_REVIEW_CAP);
    q.total_open == 0 && q.folded_items.is_empty()
}
