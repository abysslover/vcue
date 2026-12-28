//! 3-tier production quality model (`Draft` / `Standard` / `Highlight`) and deterministic
//! chapter tier auditing/planning helpers for `ProjectV4`.

use crate::v4::{ProjectV4, Shot, Take};
use crate::v4_history::ProjectHistoryV4;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;

/// Production quality tier for shots and takes.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum QualityTier {
    Draft,
    #[default]
    Standard,
    Highlight,
}

impl QualityTier {
    pub const ALL: [QualityTier; 3] = [
        QualityTier::Draft,
        QualityTier::Standard,
        QualityTier::Highlight,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Standard => "standard",
            Self::Highlight => "highlight",
        }
    }

    pub fn label_ko(self) -> &'static str {
        match self {
            Self::Draft => "초안",
            Self::Standard => "일반",
            Self::Highlight => "하이라이트",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Draft => Self::Standard,
            Self::Standard => Self::Highlight,
            Self::Highlight => Self::Draft,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Draft => Self::Highlight,
            Self::Standard => Self::Draft,
            Self::Highlight => Self::Standard,
        }
    }

    /// Promotes one tier upward without ever wrapping `Highlight` down to `Draft`.
    pub fn promote_up(self) -> Option<QualityTier> {
        match self {
            Self::Draft => Some(Self::Standard),
            Self::Standard => Some(Self::Highlight),
            Self::Highlight => None,
        }
    }

    pub fn rank(self) -> u8 {
        match self {
            Self::Draft => 1,
            Self::Standard => 2,
            Self::Highlight => 3,
        }
    }

    pub fn cost_weight(self) -> u32 {
        match self {
            Self::Draft => 1,
            Self::Standard => 3,
            Self::Highlight => 10,
        }
    }

    pub fn meets(&self, target: QualityTier) -> bool {
        self.rank() >= target.rank()
    }
}

impl fmt::Display for QualityTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Fulfillment status of a shot's active selected take relative to its target `QualityTier`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ShotTierStatus {
    MissingTake,
    MockOnly {
        current: QualityTier,
        target: QualityTier,
    },
    SeamFailed {
        current: QualityTier,
        target: QualityTier,
    },
    BelowTarget {
        current: QualityTier,
        target: QualityTier,
    },
    MeetsTarget {
        current: QualityTier,
        target: QualityTier,
    },
    ExceedsTarget {
        current: QualityTier,
        target: QualityTier,
    },
}

impl ShotTierStatus {
    pub fn is_ready(&self) -> bool {
        matches!(
            self,
            Self::MeetsTarget { .. } | Self::ExceedsTarget { .. }
        )
    }

    pub fn badge_ko(&self) -> &'static str {
        match self {
            Self::MissingTake => "영상 없음",
            Self::MockOnly { .. } => "목업(미충족)",
            Self::SeamFailed { .. } => "이음새 실패",
            Self::BelowTarget { .. } => "승격 필요",
            Self::MeetsTarget { .. } | Self::ExceedsTarget { .. } => "충족",
        }
    }
}

/// Per-shot quality tier audit entry. Derived on demand and never persisted in `vcue_project.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShotTierAudit {
    pub shot_id: String,
    pub target_tier: QualityTier,
    pub active_take_id: Option<String>,
    pub current_tier: Option<QualityTier>,
    pub status: ShotTierStatus,
    pub remaining_cost_units: u32,
}

/// Chapter-wide quality tier rollup. Derived on demand and never persisted in `vcue_project.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChapterTierSummary {
    pub draft_shots: usize,
    pub standard_shots: usize,
    pub highlight_shots: usize,
    pub missing_take_shots: usize,
    pub below_target_shots: usize,
    pub ready_shots: usize,
    pub estimated_remaining_cost_units: u32,
    pub per_shot: Vec<ShotTierAudit>,
}

/// Deterministic heuristic classifying a shot into `Draft`, `Standard`, or `Highlight`.
///
/// Priority order:
/// 1. `must_review == true` -> `Highlight`
/// 2. Explicit rough/placeholder/tbd/draft markers -> `Draft`
/// 3. Highlight / close-up / hero emotion / reverse-walk / climax markers -> `Highlight`
/// 4. Background / establishing / landscape / transition markers or no dialogue -> `Standard`
/// 5. Multi-character dialogue interaction (`line_count >= 2 && sheet_count >= 2`) -> `Highlight`
/// 6. Sensible default -> `Standard`
pub fn classify_shot_tier(
    title: &str,
    direction: &str,
    line_count: usize,
    sheet_count: usize,
    must_review: bool,
) -> QualityTier {
    if must_review {
        return QualityTier::Highlight;
    }

    let combined = format!("{} {}", title.to_lowercase(), direction.to_lowercase());

    const DRAFT_KEYWORDS: &[&str] = &[
        "rough",
        "placeholder",
        "tbd",
        "wip",
        "draft",
        "temp",
        "scratch",
        "초안",
        "임시",
        "러프",
        "미정",
        "더미",
    ];
    if contains_any(&combined, DRAFT_KEYWORDS) {
        return QualityTier::Draft;
    }

    const HIGHLIGHT_KEYWORDS: &[&str] = &[
        "highlight",
        "close-up",
        "closeup",
        "close up",
        "hero",
        "emotion",
        "emotional",
        "tears",
        "weeping",
        "crying",
        "climax",
        "reverse-walk",
        "reverse walk",
        "dramatic",
        "lipsync",
        "하이라이트",
        "클로즈업",
        "클라이맥스",
        "감정",
        "눈물",
        "오열",
        "표정",
        "절정",
        "핵심",
        "뒷걸음",
        "극적",
        "립싱크",
    ];
    if contains_any(&combined, HIGHLIGHT_KEYWORDS) {
        return QualityTier::Highlight;
    }

    const STANDARD_KEYWORDS: &[&str] = &[
        "background",
        "establishing",
        "landscape",
        "transition",
        "scenery",
        "horizon",
        "ambient",
        "cutaway",
        "배경",
        "전경",
        "풍경",
        "전환",
        "설정샷",
        "원경",
    ];
    if contains_any(&combined, STANDARD_KEYWORDS) || line_count == 0 {
        return QualityTier::Standard;
    }

    if line_count >= 2 && sheet_count >= 2 {
        return QualityTier::Highlight;
    }

    QualityTier::Standard
}

/// Audits all shots in `project` (in chapter order) against their target `QualityTier`.
pub fn audit_project_tiers(project: &ProjectV4) -> ChapterTierSummary {
    audit_project_tiers_with_history(project, None)
}

/// Audits all shots in `project` (in chapter order) against their target `QualityTier`,
/// inspecting ONLY each shot's adopted/selected take (`shot.selected_take_id`), flagging
/// mock/synthetic takes and takes derived from mock ancestors/inputs as `MockOnly`, and
/// (when `history` is provided) flagging repaired takes whose seam verification failed as
/// `SeamFailed`.
pub fn audit_project_tiers_with_history(
    project: &ProjectV4,
    history: Option<&ProjectHistoryV4>,
) -> ChapterTierSummary {
    let mut draft_shots = 0usize;
    let mut standard_shots = 0usize;
    let mut highlight_shots = 0usize;
    let mut missing_take_shots = 0usize;
    let mut below_target_shots = 0usize;
    let mut ready_shots = 0usize;
    let mut estimated_remaining_cost_units = 0u32;

    let shots = ordered_shots(project);
    let mut per_shot = Vec::with_capacity(shots.len());

    for shot in shots {
        let target = shot.quality_tier;
        match target {
            QualityTier::Draft => draft_shots += 1,
            QualityTier::Standard => standard_shots += 1,
            QualityTier::Highlight => highlight_shots += 1,
        }

        let selected = selected_take_for_shot(project, shot);
        let (active_take_id, current_tier, status, remaining_cost_units) = match selected {
            None => {
                missing_take_shots += 1;
                (
                    None,
                    None,
                    ShotTierStatus::MissingTake,
                    target.cost_weight(),
                )
            }
            Some((take, tier)) => {
                let seam_failed = history
                    .zip(take.repair_id.as_deref())
                    .map(|(h, rid)| {
                        h.seam_progress_for_hash(rid, &take.id, &take.video.sha256)
                            .seam_failed
                            || h.seam_progress(rid, &take.id).seam_failed
                    })
                    .unwrap_or(false);

                let status = if project.is_take_mock_or_derived(&take.id) {
                    below_target_shots += 1;
                    ShotTierStatus::MockOnly {
                        current: tier,
                        target,
                    }
                } else if seam_failed {
                    below_target_shots += 1;
                    ShotTierStatus::SeamFailed {
                        current: tier,
                        target,
                    }
                } else if tier.rank() < target.rank() {
                    below_target_shots += 1;
                    ShotTierStatus::BelowTarget {
                        current: tier,
                        target,
                    }
                } else if tier.rank() == target.rank() {
                    ready_shots += 1;
                    ShotTierStatus::MeetsTarget {
                        current: tier,
                        target,
                    }
                } else {
                    ready_shots += 1;
                    ShotTierStatus::ExceedsTarget {
                        current: tier,
                        target,
                    }
                };
                let rem = if status.is_ready() {
                    0
                } else {
                    target.cost_weight()
                };
                (Some(take.id.clone()), Some(tier), status, rem)
            }
        };

        estimated_remaining_cost_units =
            estimated_remaining_cost_units.saturating_add(remaining_cost_units);
        per_shot.push(ShotTierAudit {
            shot_id: shot.id.clone(),
            target_tier: target,
            active_take_id,
            current_tier,
            status,
            remaining_cost_units,
        });
    }

    ChapterTierSummary {
        draft_shots,
        standard_shots,
        highlight_shots,
        missing_take_shots,
        below_target_shots,
        ready_shots,
        estimated_remaining_cost_units,
        per_shot,
    }
}

/// Returns ordered shot IDs that require work during `pass_tier`:
/// - `Draft`: shots with no take yet.
/// - `Standard`: shots targeting `Standard` or `Highlight` whose best take is missing or `Draft`.
/// - `Highlight`: shots targeting `Highlight` whose best take is missing or `< Highlight`.
pub fn shots_needing_tier_pass(project: &ProjectV4, pass_tier: QualityTier) -> Vec<String> {
    let mut out = Vec::new();
    for shot in ordered_shots(project) {
        let best_tier = best_take_for_shot(project, shot).map(|(_, tier)| tier);
        let needs = match pass_tier {
            QualityTier::Draft => best_tier.is_none(),
            QualityTier::Standard => {
                shot.quality_tier.meets(QualityTier::Standard)
                    && match best_tier {
                        None => true,
                        Some(current) => !current.meets(QualityTier::Standard),
                    }
            }
            QualityTier::Highlight => {
                shot.quality_tier == QualityTier::Highlight
                    && match best_tier {
                        None => true,
                        Some(current) => !current.meets(QualityTier::Highlight),
                    }
            }
        };
        if needs {
            out.push(shot.id.clone());
        }
    }
    out
}

fn ordered_shots(project: &ProjectV4) -> Vec<&Shot> {
    let mut out = Vec::with_capacity(project.shots.len());
    let mut seen = BTreeSet::new();
    for sid in &project.chapter.shot_ids {
        if let Some(shot) = project.shot(sid) {
            if seen.insert(shot.id.as_str()) {
                out.push(shot);
            }
        }
    }
    for shot in &project.shots {
        if seen.insert(shot.id.as_str()) {
            out.push(shot);
        }
    }
    out
}

fn effective_take_tier(take: &Take) -> QualityTier {
    take.quality_tier.unwrap_or(QualityTier::Standard)
}

fn selected_take_for_shot<'a>(project: &'a ProjectV4, shot: &Shot) -> Option<(&'a Take, QualityTier)> {
    let tid = shot.selected_take_id.as_deref()?;
    let take = project.take(tid)?;
    if take.shot_id != shot.id {
        return None;
    }
    Some((take, effective_take_tier(take)))
}

fn best_take_for_shot<'a>(project: &'a ProjectV4, shot: &Shot) -> Option<(&'a Take, QualityTier)> {
    let mut best: Option<(&'a Take, QualityTier, u8, usize)> = None;
    for (idx, take) in project.takes.iter().enumerate() {
        if take.shot_id != shot.id {
            continue;
        }
        let tier = effective_take_tier(take);
        let pref = if shot.approved_take_id.as_deref() == Some(take.id.as_str()) {
            2u8
        } else if shot.selected_take_id.as_deref() == Some(take.id.as_str()) {
            1u8
        } else {
            0u8
        };
        let replace = match best {
            None => true,
            Some((_, b_tier, b_pref, b_idx)) => {
                (tier.rank(), pref, idx) > (b_tier.rank(), b_pref, b_idx)
            }
        };
        if replace {
            best = Some((take, tier, pref, idx));
        }
    }
    best.map(|(take, tier, _, _)| (take, tier))
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|k| haystack.contains(k))
}
