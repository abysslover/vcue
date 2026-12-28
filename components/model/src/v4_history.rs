//! Persistent undo/redo history, UI session state, and seam-review adoption guard
//! stored in `vcue_history.json` (`vcue.history/v4`), kept strictly separate from `ProjectV4`.

use crate::io::{load_json, save_json_atomic, SaveReport};
use crate::v4::{ProjectV4, Repair, RepairAfter, Take};
use crate::{ModelError, ModelResult};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub const SCHEMA_HISTORY_V4: &str = "vcue.history/v4";
pub const HISTORY_V4_FILENAME: &str = "vcue_history.json";
pub const MAX_UNDO_ENTRIES: usize = 32;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeamReviewProgress {
    pub before_checked: bool,
    pub after_checked: bool,
    #[serde(default)]
    pub seam_failed: bool,
    #[serde(default)]
    pub warning_acknowledged: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seam_detail: Option<String>,
}

impl SeamReviewProgress {
    pub fn both_checked(&self) -> bool {
        self.before_checked && self.after_checked
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryEntry {
    pub label: String,
    pub project: ProjectV4,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectHistoryV4 {
    pub schema: String,
    #[serde(default)]
    pub undo_stack: Vec<HistoryEntry>,
    #[serde(default)]
    pub redo_stack: Vec<HistoryEntry>,
    #[serde(default)]
    pub selected_shot_id: Option<String>,
    #[serde(default)]
    pub playhead_frame: u32,
    #[serde(default)]
    pub seam_reviews: BTreeMap<String, SeamReviewProgress>,
    #[serde(default)]
    pub active_repair_id: Option<String>,
    #[serde(default)]
    pub next_take_seq: u64,
    #[serde(default)]
    pub next_repair_seq: u64,
    #[serde(default)]
    pub next_asset_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted_job_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_plan_path: Option<String>,
}

impl Default for ProjectHistoryV4 {
    fn default() -> Self {
        Self::new()
    }
}

impl ProjectHistoryV4 {
    pub fn new() -> Self {
        Self {
            schema: SCHEMA_HISTORY_V4.to_string(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            selected_shot_id: None,
            playhead_frame: 0,
            seam_reviews: BTreeMap::new(),
            active_repair_id: None,
            next_take_seq: 0,
            next_repair_seq: 0,
            next_asset_seq: 0,
            interrupted_job_note: None,
            source_plan_path: None,
        }
    }

    pub fn load(path: impl AsRef<Path>) -> ModelResult<Self> {
        let history: Self = load_json(path)?;
        if history.schema != SCHEMA_HISTORY_V4 {
            return Err(ModelError::Validation(format!(
                "invalid history schema '{}', expected '{}'",
                history.schema, SCHEMA_HISTORY_V4
            )));
        }
        Ok(history)
    }

    pub fn save_atomic(&self, path: impl AsRef<Path>) -> ModelResult<SaveReport> {
        save_json_atomic(path, self)
    }

    /// Monotonically allocates a new take sequence number strictly above `self.next_take_seq`
    /// and above any take count or trailing numeric suffix in `project`, `undo_stack`, or `redo_stack`.
    pub fn allocate_take_seq(&mut self, project: &ProjectV4) -> u64 {
        let mut floor = self.next_take_seq;
        for snapshot in std::iter::once(project)
            .chain(self.undo_stack.iter().map(|e| &e.project))
            .chain(self.redo_stack.iter().map(|e| &e.project))
        {
            floor = floor.max(snapshot.takes.len() as u64);
            for take in &snapshot.takes {
                if let Some(n) = trailing_u64(&take.id) {
                    floor = floor.max(n);
                }
            }
        }
        let next = floor.saturating_add(1);
        self.next_take_seq = next;
        next
    }

    /// Monotonically allocates a new repair sequence number strictly above `self.next_repair_seq`
    /// and above any repair count or trailing numeric suffix in `project`, `undo_stack`, or `redo_stack`.
    pub fn allocate_repair_seq(&mut self, project: &ProjectV4) -> u64 {
        let mut floor = self.next_repair_seq;
        for snapshot in std::iter::once(project)
            .chain(self.undo_stack.iter().map(|e| &e.project))
            .chain(self.redo_stack.iter().map(|e| &e.project))
        {
            floor = floor.max(snapshot.repairs.len() as u64);
            for repair in &snapshot.repairs {
                if let Some(n) = trailing_u64(&repair.id) {
                    floor = floor.max(n);
                }
            }
        }
        let next = floor.saturating_add(1);
        self.next_repair_seq = next;
        next
    }

    /// Monotonically allocates a new asset sequence number strictly above `self.next_asset_seq`.
    pub fn allocate_asset_seq(&mut self) -> u64 {
        let next = self.next_asset_seq.saturating_add(1);
        self.next_asset_seq = next;
        next
    }

    /// Canonical legacy seam review map key `"{repair_id}:{candidate_take_id}"`.
    pub fn seam_review_key(repair_id: &str, candidate_take_id: &str) -> String {
        format!("{repair_id}:{candidate_take_id}")
    }

    /// Hash-bound seam review map key `"{repair_id}:{candidate_take_id}:{video_sha256}"`.
    pub fn seam_review_key_for_hash(
        repair_id: &str,
        candidate_take_id: &str,
        video_sha256: &str,
    ) -> String {
        format!("{repair_id}:{candidate_take_id}:{video_sha256}")
    }

    pub fn mark_before_checked(&mut self, repair_id: &str, candidate_take_id: &str) {
        let key = Self::seam_review_key(repair_id, candidate_take_id);
        self.seam_reviews.entry(key).or_default().before_checked = true;
    }

    pub fn mark_before_checked_for_hash(
        &mut self,
        repair_id: &str,
        candidate_take_id: &str,
        video_sha256: &str,
    ) {
        let key = Self::seam_review_key_for_hash(repair_id, candidate_take_id, video_sha256);
        self.seam_reviews.entry(key).or_default().before_checked = true;
    }

    pub fn mark_after_checked(&mut self, repair_id: &str, candidate_take_id: &str) {
        let key = Self::seam_review_key(repair_id, candidate_take_id);
        self.seam_reviews.entry(key).or_default().after_checked = true;
    }

    pub fn mark_after_checked_for_hash(
        &mut self,
        repair_id: &str,
        candidate_take_id: &str,
        video_sha256: &str,
    ) {
        let key = Self::seam_review_key_for_hash(repair_id, candidate_take_id, video_sha256);
        self.seam_reviews.entry(key).or_default().after_checked = true;
    }

    /// Records the automated seam verification result for `(repair_id, candidate_take_id)`.
    /// When `passed == false`, resets `warning_acknowledged` to `false` so explicit user
    /// acknowledgement is required before adopting this candidate.
    pub fn record_seam_verification(
        &mut self,
        repair_id: &str,
        candidate_take_id: &str,
        passed: bool,
        detail: impl Into<String>,
    ) {
        let key = Self::seam_review_key(repair_id, candidate_take_id);
        let entry = self.seam_reviews.entry(key).or_default();
        entry.seam_failed = !passed;
        entry.seam_detail = Some(detail.into());
        if entry.seam_failed {
            entry.warning_acknowledged = false;
        }
    }

    /// Records the automated seam verification result bound to `(repair_id, candidate_take_id, video_sha256)`.
    /// When `passed == false`, resets `warning_acknowledged` to `false`.
    pub fn record_seam_verification_for_hash(
        &mut self,
        repair_id: &str,
        candidate_take_id: &str,
        video_sha256: &str,
        passed: bool,
        detail: impl Into<String>,
    ) {
        let key = Self::seam_review_key_for_hash(repair_id, candidate_take_id, video_sha256);
        let entry = self.seam_reviews.entry(key).or_default();
        entry.seam_failed = !passed;
        entry.seam_detail = Some(detail.into());
        if entry.seam_failed {
            entry.warning_acknowledged = false;
        }
    }

    /// Records explicit user acknowledgement of a failed seam warning for `(repair_id, candidate_take_id)`.
    pub fn acknowledge_seam_warning(&mut self, repair_id: &str, candidate_take_id: &str) {
        let key = Self::seam_review_key(repair_id, candidate_take_id);
        self.seam_reviews.entry(key).or_default().warning_acknowledged = true;
    }

    /// Records explicit user acknowledgement of a failed seam warning bound to `(repair_id, candidate_take_id, video_sha256)`.
    pub fn acknowledge_seam_warning_for_hash(
        &mut self,
        repair_id: &str,
        candidate_take_id: &str,
        video_sha256: &str,
    ) {
        let key = Self::seam_review_key_for_hash(repair_id, candidate_take_id, video_sha256);
        self.seam_reviews.entry(key).or_default().warning_acknowledged = true;
    }

    /// Returns the stored seam review progress for `(repair_id, candidate_take_id)`, or defaults.
    pub fn seam_progress(&self, repair_id: &str, candidate_take_id: &str) -> SeamReviewProgress {
        let key = Self::seam_review_key(repair_id, candidate_take_id);
        self.seam_reviews.get(&key).cloned().unwrap_or_default()
    }

    /// Returns the hash-bound seam review progress for `(repair_id, candidate_take_id, video_sha256)`,
    /// never inheriting progress from another video hash or legacy 2-part key.
    pub fn seam_progress_for_hash(
        &self,
        repair_id: &str,
        candidate_take_id: &str,
        video_sha256: &str,
    ) -> SeamReviewProgress {
        let key = Self::seam_review_key_for_hash(repair_id, candidate_take_id, video_sha256);
        self.seam_reviews.get(&key).cloned().unwrap_or_default()
    }

    /// Pushes a pre-mutation `ProjectV4` snapshot onto `undo_stack` (capped at 32 entries)
    /// and clears `redo_stack`.
    pub fn push_undo(&mut self, label: impl Into<String>, snapshot: ProjectV4) {
        self.undo_stack.push(HistoryEntry {
            label: label.into(),
            project: snapshot,
        });
        if self.undo_stack.len() > MAX_UNDO_ENTRIES {
            let excess = self.undo_stack.len() - MAX_UNDO_ENTRIES;
            self.undo_stack.drain(0..excess);
        }
        self.redo_stack.clear();
    }

    /// Pops the latest undo entry, pushing `current` onto `redo_stack`.
    pub fn undo(&mut self, current: ProjectV4) -> Option<(String, ProjectV4)> {
        let entry = self.undo_stack.pop()?;
        self.redo_stack.push(HistoryEntry {
            label: entry.label.clone(),
            project: current,
        });
        if self.redo_stack.len() > MAX_UNDO_ENTRIES {
            let excess = self.redo_stack.len() - MAX_UNDO_ENTRIES;
            self.redo_stack.drain(0..excess);
        }
        Some((entry.label, entry.project))
    }

    /// Pops the latest redo entry, pushing `current` onto `undo_stack`.
    pub fn redo(&mut self, current: ProjectV4) -> Option<(String, ProjectV4)> {
        let entry = self.redo_stack.pop()?;
        self.undo_stack.push(HistoryEntry {
            label: entry.label.clone(),
            project: current,
        });
        if self.undo_stack.len() > MAX_UNDO_ENTRIES {
            let excess = self.undo_stack.len() - MAX_UNDO_ENTRIES;
            self.undo_stack.drain(0..excess);
        }
        Some((entry.label, entry.project))
    }

    /// Enforces mandatory seam-check review (and warning acknowledgement on failed seams)
    /// before adopting a repair candidate take (legacy 2-part key).
    ///
    /// - `RepairAfter::KeepAfter`: requires BOTH `before_checked` and `after_checked`.
    /// - `RepairAfter::RegenerateToCut`: requires `before_checked`.
    /// - Failed seam verification (`seam_failed == true`): also requires `warning_acknowledged == true`.
    pub fn can_adopt_candidate(
        &self,
        repair: &Repair,
        candidate_take_id: &str,
    ) -> Result<(), String> {
        let key = Self::seam_review_key(&repair.id, candidate_take_id);
        let progress = self.seam_progress(&repair.id, candidate_take_id);
        validate_seam_review(repair, &key, &progress)
    }

    /// Enforces mandatory hash-bound seam-check review before adopting `candidate_take`.
    /// Strictly checks `seam_review_key_for_hash(&repair.id, &candidate_take.id, &candidate_take.video.sha256)`
    /// and never inherits review state from a different video hash or legacy 2-part key.
    pub fn can_adopt_take(&self, repair: &Repair, candidate_take: &Take) -> Result<(), String> {
        if candidate_take.video.sha256.trim().is_empty() {
            return Err(format!(
                "후보 영상 해시가 비어 있어 이음새 검수를 확인할 수 없습니다 ({}:{})",
                repair.id, candidate_take.id
            ));
        }
        let key = Self::seam_review_key_for_hash(
            &repair.id,
            &candidate_take.id,
            &candidate_take.video.sha256,
        );
        let progress = self.seam_progress_for_hash(
            &repair.id,
            &candidate_take.id,
            &candidate_take.video.sha256,
        );
        validate_seam_review(repair, &key, &progress)
    }
}

fn validate_seam_review(
    repair: &Repair,
    key: &str,
    progress: &SeamReviewProgress,
) -> Result<(), String> {
    match &repair.after {
        RepairAfter::KeepAfter { .. } => {
            if !progress.before_checked && !progress.after_checked {
                return Err(format!(
                    "앞 이음새와 뒤 이음새를 모두 확인해야 채택할 수 있습니다 ({key})"
                ));
            }
            if !progress.before_checked {
                return Err(format!(
                    "앞 이음새를 확인해야 채택할 수 있습니다 ({key})"
                ));
            }
            if !progress.after_checked {
                return Err(format!(
                    "뒤 이음새를 확인해야 채택할 수 있습니다 ({key})"
                ));
            }
        }
        RepairAfter::RegenerateToCut { .. } => {
            if !progress.before_checked {
                return Err(format!(
                    "앞 이음새를 확인해야 채택할 수 있습니다 ({key})"
                ));
            }
        }
    }
    if progress.seam_failed && !progress.warning_acknowledged {
        let detail = progress
            .seam_detail
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("이음새 검증 기준 미달");
        return Err(format!(
            "이음새 검증에 실패했습니다 ({detail}). 경고를 명시적으로 확인해야 채택할 수 있습니다 ({key})"
        ));
    }
    Ok(())
}

fn trailing_u64(s: &str) -> Option<u64> {
    let digits_start = s
        .bytes()
        .rposition(|b| !b.is_ascii_digit())
        .map(|i| i + 1)
        .unwrap_or(0);
    let tail = &s[digits_start..];
    if tail.is_empty() {
        None
    } else {
        tail.parse::<u64>().ok()
    }
}
