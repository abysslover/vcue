//! Minimal v0.0.4 project schema, dynamic span/BGM resolution, immutable take lineage,
//! and locked sheet versioning.

pub use crate::io::{sha256_bytes, sha256_file};
pub use crate::v4_bgm::{BgmDip, BgmMixConfig};
pub use crate::v4_blocking::{ShotBlocking, SpatialSet, SpatialSetReferenceImage};
pub use crate::v4_impact::{ChangeImpactReport, StaleStatus};
pub use crate::v4_objects::{
    ObjectAsset, ObjectCategory, ObjectGenRequest, ObjectGenStatus, ObjectRefImage,
};
pub use crate::v4_parts::{effective_part_label, effective_shot_part_label, part_label_matches};
pub use crate::v4_tiers::QualityTier;

use crate::io::{load_json, save_json_atomic, save_json_atomic_no_fsync, SaveReport};
use crate::{ModelError, ModelResult};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

pub const SCHEMA_PROJECT_V4: &str = "vcue.project/v4";
pub const PROJECT_V4_FILENAME: &str = "vcue_project.json";
/// Sentinel stored in `Take.first_frame_sha256` when a take was created/imported while
/// `shot.no_first_frame == true` (text-only mode).
pub const FIRST_FRAME_NONE_SENTINEL: &str = "none";

/// Returns true when `path` references a mock or synthetic placeholder asset.
pub fn is_mock_asset_path(path: &str) -> bool {
    let norm = path.replace('\\', "/").to_ascii_lowercase();
    norm.starts_with("mock/")
        || norm.contains("/mock/")
        || norm.contains("_mock_")
        || norm.contains("mock_bridge_")
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileRef {
    pub path: String,
    pub sha256: String,
}

impl FileRef {
    /// Builds a `FileRef` by streaming `path` for its SHA-256 while storing `rel_path`.
    pub fn from_file(path: impl AsRef<Path>, rel_path: impl Into<String>) -> ModelResult<Self> {
        let sha256 = sha256_file(path.as_ref())?;
        Ok(Self {
            path: rel_path.into(),
            sha256,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShotAnchor {
    pub shot_id: String,
    #[serde(default)]
    pub offset_frames: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BgmRegion {
    pub id: String,
    pub audio: FileRef,
    pub start: ShotAnchor,
    pub end: ShotAnchor,
    pub source_in_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_out_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_id: Option<String>,
    pub gain_db: f32,
    pub duck_db: f32,
    pub fade_in_ms: u32,
    pub fade_out_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BgmCandidate {
    pub id: String,
    pub label: String,
    pub audio: FileRef,
    #[serde(default)]
    pub seed: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prompt: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub structure: String,
    #[serde(default)]
    pub duration_sec: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe: Option<Recipe>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptEntry {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verse: Option<String>,
    pub speaker: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub say: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shot_id: Option<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub act_label: Option<String>,
    #[serde(default)]
    pub adapted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Chapter {
    pub schema: String,
    pub id: String,
    pub title: String,
    pub fps: u32,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub shot_ids: Vec<String>,
    #[serde(default)]
    pub bgm_regions: Vec<BgmRegion>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bgm_candidates: Vec<BgmCandidate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_bgm_candidate_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub script: Vec<ScriptEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bgm_mix: Option<BgmMixConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bgm_dips: Vec<BgmDip>,
}

impl Chapter {
    pub fn bgm_candidate(&self, id: &str) -> Option<&BgmCandidate> {
        self.bgm_candidates.iter().find(|c| c.id == id)
    }

    pub fn selected_bgm_candidate(&self) -> Option<&BgmCandidate> {
        self.selected_bgm_candidate_id
            .as_deref()
            .and_then(|id| self.bgm_candidate(id))
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Line {
    pub id: String,
    pub speaker: String,
    pub text: String,
    #[serde(default)]
    pub tts_text: Option<String>,
    pub voice_id: String,
    #[serde(default)]
    pub audio: Option<FileRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_text_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub subtitle_only: bool,
}

impl Line {
    /// Returns true when this line requires synthesized or recorded voice audio.
    pub fn needs_voice_audio(&self) -> bool {
        !self.subtitle_only
    }

    /// Returns true when `self.audio` is present and its recorded `audio_text_sha256`
    /// no longer matches the SHA-256 of the current `self.text` bytes.
    pub fn is_audio_stale_for_text(&self) -> bool {
        if self.subtitle_only {
            return false;
        }
        self.audio.is_some()
            && self
                .audio_text_sha256
                .as_deref()
                .map(|h| h != sha256_bytes(self.text.as_bytes()))
                .unwrap_or(false)
    }

    /// Returns true when `self.audio` is present but `self.audio_text_sha256` is `None`
    /// (legacy line without a recorded text digest).
    pub fn is_audio_text_indeterminate(&self) -> bool {
        if self.subtitle_only {
            return false;
        }
        self.audio.is_some() && self.audio_text_sha256.is_none()
    }

    /// Records the SHA-256 of `prev_text` on a legacy line (`audio.is_some()` and
    /// `audio_text_sha256.is_none()`) so mutating `self.text` immediately makes
    /// `is_audio_stale_for_text()` evaluate to `true`.
    pub fn mark_text_edited_from_legacy(&mut self, prev_text: &str) {
        if self.audio.is_some() && self.audio_text_sha256.is_none() {
            self.audio_text_sha256 = Some(sha256_bytes(prev_text.as_bytes()));
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShotLineRef {
    pub line_id: String,
    pub offset_frames: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyframeCandidate {
    pub id: String,
    pub image: FileRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe: Option<Recipe>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shot {
    pub id: String,
    pub title: String,
    pub direction: String,
    pub duration_frames: u32,
    #[serde(default)]
    pub lines: Vec<ShotLineRef>,
    #[serde(default)]
    pub sheet_ids: Vec<String>,
    #[serde(default)]
    pub selected_take_id: Option<String>,
    #[serde(default)]
    pub approved_take_id: Option<String>,
    #[serde(default)]
    pub quality_tier: QualityTier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocking: Option<ShotBlocking>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub first_frames: Vec<KeyframeCandidate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_first_frame_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_first_frame_id: Option<String>,
    #[serde(default)]
    pub no_first_frame: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub act_label: Option<String>,
}

impl Shot {
    /// Returns true only when this shot has an approved take and it is currently selected.
    pub fn is_selected_approved(&self) -> bool {
        self.approved_take_id.is_some() && self.selected_take_id == self.approved_take_id
    }

    pub fn first_frame(&self, id: &str) -> Option<&KeyframeCandidate> {
        self.first_frames.iter().find(|k| k.id == id)
    }

    pub fn approved_first_frame(&self) -> Option<&KeyframeCandidate> {
        self.approved_first_frame_id
            .as_deref()
            .and_then(|id| self.first_frame(id))
    }

    pub fn selected_first_frame(&self) -> Option<&KeyframeCandidate> {
        self.selected_first_frame_id
            .as_deref()
            .and_then(|id| self.first_frame(id))
    }

    pub fn is_first_frame_ready_for_final_video(&self) -> bool {
        self.no_first_frame
            || (self.approved_first_frame_id.is_some()
                && self.selected_first_frame_id == self.approved_first_frame_id
                && self.approved_first_frame().is_some())
    }

    /// Returns the recorded first-frame marker for a newly created/imported `Take`:
    /// `Some("none")` when `no_first_frame == true`, `Some(kf.image.sha256)` when an
    /// approved first frame is set, or `None` if neither is configured.
    pub fn current_first_frame_sha256(&self) -> Option<String> {
        if self.no_first_frame {
            Some(FIRST_FRAME_NONE_SENTINEL.to_string())
        } else {
            self.approved_first_frame()
                .map(|kf| kf.image.sha256.clone())
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TakeOrigin {
    Imported,
    Generated,
    Repaired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleBoundInput {
    pub role: String,
    pub path: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    pub engine: String,
    pub workflow_sha: String,
    pub prompt: String,
    pub seed: u64,
    #[serde(default)]
    pub inputs: Vec<FileRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub role_inputs: Vec<RoleBoundInput>,
}

/// Immutable take record. Once appended to `ProjectV4::takes`, a `Take` is never overwritten.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Take {
    pub id: String,
    pub shot_id: String,
    pub origin: TakeOrigin,
    pub video: FileRef,
    pub in_frame: u32,
    pub frame_count: u32,
    #[serde(default)]
    pub parent_take_id: Option<String>,
    #[serde(default)]
    pub repair_id: Option<String>,
    #[serde(default)]
    pub recipe: Option<Recipe>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_tier: Option<QualityTier>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_frame_sha256: Option<String>,
}

impl Take {
    /// Returns true when this take was produced by a mock/synthetic placeholder pipeline
    /// rather than a real production video/import source.
    pub fn is_mock_or_synthetic(&self) -> bool {
        if self.id.to_ascii_lowercase().contains("_mock_")
            || is_mock_asset_path(&self.video.path)
        {
            return true;
        }
        self.recipe
            .as_ref()
            .map(|r| {
                let e = r.engine.to_ascii_lowercase();
                let w = r.workflow_sha.to_ascii_lowercase();
                e.contains("mock")
                    || e.contains("synthetic")
                    || w.contains("mock")
                    || w.contains("synthetic")
            })
            .unwrap_or(false)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum RepairAfter {
    KeepAfter { frame: u32 },
    RegenerateToCut { keyframe: FileRef },
}

/// Take-relative 0-based repair descriptor using half-open defect interval `[defect[0], defect[1])`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Repair {
    pub id: String,
    pub base_take_id: String,
    pub defect: [u32; 2],
    pub before_frame: u32,
    pub after: RepairAfter,
    pub instruction: String,
    #[serde(default)]
    pub candidate_take_ids: Vec<String>,
    #[serde(default)]
    pub chosen_take_id: Option<String>,
}

impl Repair {
    /// Returns true once at least one candidate take has been generated for this repair.
    pub fn is_immutable(&self) -> bool {
        !self.candidate_take_ids.is_empty()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FourViews {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face: Option<FileRef>,
    #[serde(default)]
    pub front: Option<FileRef>,
    #[serde(default)]
    pub left: Option<FileRef>,
    #[serde(default)]
    pub right: Option<FileRef>,
    #[serde(default)]
    pub back: Option<FileRef>,
}

impl FourViews {
    pub fn iter_named(&self) -> impl Iterator<Item = (&'static str, &FileRef)> {
        [
            ("face", self.face.as_ref()),
            ("front", self.front.as_ref()),
            ("left", self.left.as_ref()),
            ("right", self.right.as_ref()),
            ("back", self.back.as_ref()),
        ]
        .into_iter()
        .filter_map(|(name, opt)| opt.map(|f| (name, f)))
    }

    pub fn iter_turnaround_named(&self) -> impl Iterator<Item = (&'static str, &FileRef)> {
        [
            ("front", self.front.as_ref()),
            ("left", self.left.as_ref()),
            ("right", self.right.as_ref()),
            ("back", self.back.as_ref()),
        ]
        .into_iter()
        .filter_map(|(name, opt)| opt.map(|f| (name, f)))
    }

    pub fn turnaround_count(&self) -> usize {
        self.iter_turnaround_named().count()
    }

    pub fn is_valid_angle(angle: &str) -> bool {
        matches!(
            angle.trim().to_ascii_lowercase().as_str(),
            "face" | "front" | "left" | "right" | "back"
        )
    }

    pub fn view(&self, angle: &str) -> Option<&FileRef> {
        match angle.trim().to_ascii_lowercase().as_str() {
            "face" => self.face.as_ref(),
            "front" => self.front.as_ref(),
            "left" => self.left.as_ref(),
            "right" => self.right.as_ref(),
            "back" => self.back.as_ref(),
            _ => None,
        }
    }

    pub fn set_view(&mut self, angle: &str, file: Option<FileRef>) -> Result<(), String> {
        match angle.trim().to_ascii_lowercase().as_str() {
            "face" => self.face = file,
            "front" => self.front = file,
            "left" => self.left = file,
            "right" => self.right = file,
            "back" => self.back = file,
            other => {
                return Err(format!(
                    "invalid angle '{other}' (expected face, front, left, right, or back)"
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sheet {
    pub id: String,
    pub character_id: String,
    pub age: String,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "name_ko")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "label_ko")]
    pub age_label: Option<String>,
    pub outfit: String,
    pub views: FourViews,
    #[serde(default)]
    pub forbid: Vec<String>,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectV4 {
    pub schema: String,
    pub chapter: Chapter,
    #[serde(default)]
    pub lines: Vec<Line>,
    #[serde(default)]
    pub shots: Vec<Shot>,
    #[serde(default)]
    pub takes: Vec<Take>,
    #[serde(default)]
    pub repairs: Vec<Repair>,
    #[serde(default)]
    pub sheets: Vec<Sheet>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sets: Vec<SpatialSet>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<ObjectAsset>,
}

/// Dynamically computed shot span on the chapter timeline. Never persisted in JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComputedShotSpan {
    pub shot_id: String,
    pub start_frame: u32,
    pub end_frame: u32,
    pub duration_frames: u32,
}

impl ProjectV4 {
    pub fn load(path: impl AsRef<Path>) -> ModelResult<Self> {
        load_json(path)
    }

    pub fn save_atomic(&self, path: impl AsRef<Path>) -> ModelResult<SaveReport> {
        save_json_atomic(path, self)
    }

    pub fn save_atomic_no_fsync(&self, path: impl AsRef<Path>) -> ModelResult<SaveReport> {
        save_json_atomic_no_fsync(path, self)
    }

    pub fn shot(&self, id: &str) -> Option<&Shot> {
        self.shots.iter().find(|s| s.id == id)
    }

    pub fn shot_mut(&mut self, id: &str) -> Option<&mut Shot> {
        self.shots.iter_mut().find(|s| s.id == id)
    }

    pub fn line(&self, id: &str) -> Option<&Line> {
        self.lines.iter().find(|l| l.id == id)
    }

    pub fn line_mut(&mut self, id: &str) -> Option<&mut Line> {
        self.lines.iter_mut().find(|l| l.id == id)
    }

    pub fn take(&self, id: &str) -> Option<&Take> {
        self.takes.iter().find(|t| t.id == id)
    }

    pub fn repair(&self, id: &str) -> Option<&Repair> {
        self.repairs.iter().find(|r| r.id == id)
    }

    pub fn repair_mut(&mut self, id: &str) -> Option<&mut Repair> {
        self.repairs.iter_mut().find(|r| r.id == id)
    }

    pub fn sheet(&self, id: &str) -> Option<&Sheet> {
        self.sheets.iter().find(|s| s.id == id)
    }

    pub fn sheet_mut(&mut self, id: &str) -> Option<&mut Sheet> {
        self.sheets.iter_mut().find(|s| s.id == id)
    }

    pub fn set(&self, id: &str) -> Option<&SpatialSet> {
        self.sets.iter().find(|s| s.id == id)
    }

    pub fn set_mut(&mut self, id: &str) -> Option<&mut SpatialSet> {
        self.sets.iter_mut().find(|s| s.id == id)
    }

    pub fn object(&self, id: &str) -> Option<&ObjectAsset> {
        self.objects.iter().find(|o| o.id == id)
    }

    pub fn object_mut(&mut self, id: &str) -> Option<&mut ObjectAsset> {
        self.objects.iter_mut().find(|o| o.id == id)
    }

    /// Walks `parent_take_id` (and linked repair base take) recursively with a cycle guard,
    /// returning true if any take in the lineage is mock/synthetic, uses a mock video path,
    /// or references any mock input asset in its recipe (or repair keyframe).
    pub fn is_take_mock_or_derived(&self, take_id: &str) -> bool {
        let mut visited: BTreeSet<&str> = BTreeSet::new();
        let mut stack = vec![take_id];
        while let Some(tid) = stack.pop() {
            if !visited.insert(tid) {
                continue;
            }
            let Some(take) = self.take(tid) else {
                continue;
            };
            if take.is_mock_or_synthetic() || is_mock_asset_path(&take.video.path) {
                return true;
            }
            if let Some(recipe) = &take.recipe {
                if recipe
                    .inputs
                    .iter()
                    .any(|inp| is_mock_asset_path(&inp.path))
                {
                    return true;
                }
            }
            if let Some(parent_id) = take.parent_take_id.as_deref() {
                stack.push(parent_id);
            }
            if let Some(repair_id) = take.repair_id.as_deref() {
                if let Some(repair) = self.repair(repair_id) {
                    if let RepairAfter::RegenerateToCut { keyframe } = &repair.after {
                        if is_mock_asset_path(&keyframe.path) {
                            return true;
                        }
                    }
                    stack.push(repair.base_take_id.as_str());
                }
            }
        }
        false
    }

    /// Returns IDs of all lines in `self.lines` that do not appear in any `Shot::lines`.
    pub fn unassigned_line_ids(&self) -> Vec<String> {
        let assigned: BTreeSet<&str> = self
            .shots
            .iter()
            .flat_map(|s| s.lines.iter().map(|lr| lr.line_id.as_str()))
            .collect();
        self.lines
            .iter()
            .filter(|l| !assigned.contains(l.id.as_str()))
            .map(|l| l.id.clone())
            .collect()
    }

    /// Dynamically computes contiguous shot frame spans from `chapter.shot_ids` order.
    pub fn computed_shot_spans(&self) -> Vec<ComputedShotSpan> {
        let mut cursor = 0u32;
        let mut spans = Vec::with_capacity(self.chapter.shot_ids.len());
        for shot_id in &self.chapter.shot_ids {
            if let Some(shot) = self.shot(shot_id) {
                let start_frame = cursor;
                let end_frame = cursor.saturating_add(shot.duration_frames);
                spans.push(ComputedShotSpan {
                    shot_id: shot.id.clone(),
                    start_frame,
                    end_frame,
                    duration_frames: shot.duration_frames,
                });
                cursor = end_frame;
            }
        }
        spans
    }

    /// Total computed chapter length in frames.
    pub fn total_frames(&self) -> u32 {
        self.computed_shot_spans()
            .last()
            .map(|s| s.end_frame)
            .unwrap_or(0)
    }

    /// Resolves a `BgmRegion`'s shot-anchored start and end to absolute chapter frame indices.
    pub fn resolve_bgm_region_frames(&self, region: &BgmRegion) -> Option<(u32, u32)> {
        let spans = self.computed_shot_spans();
        let start_span = spans.iter().find(|s| s.shot_id == region.start.shot_id)?;
        let end_span = spans.iter().find(|s| s.shot_id == region.end.shot_id)?;
        let start_frame = start_span
            .start_frame
            .saturating_add(region.start.offset_frames);
        let end_frame = end_span
            .start_frame
            .saturating_add(region.end.offset_frames);
        if end_frame < start_frame {
            return None;
        }
        Some((start_frame, end_frame))
    }

    /// Appends a new immutable `Take`, rejecting duplicate `take.id` or unknown `shot_id`.
    pub fn append_take(&mut self, take: Take) -> Result<(), ModelError> {
        if take.id.is_empty() {
            return Err(ModelError::Validation("take.id must not be empty".to_string()));
        }
        if self.takes.iter().any(|t| t.id == take.id) {
            return Err(ModelError::Validation(format!(
                "take '{}' already exists and is immutable",
                take.id
            )));
        }
        if self.shot(&take.shot_id).is_none() {
            return Err(ModelError::Validation(format!(
                "take '{}' references unknown shot '{}'",
                take.id, take.shot_id
            )));
        }
        self.takes.push(take);
        Ok(())
    }

    /// Updates a character sheet. If `locked == true`, leaves the locked sheet untouched,
    /// creates a new unlocked versioned sheet (`{base}_v{n}`), and repoints `Shot.sheet_ids`
    /// without ever deleting `Shot.approved_take_id`.
    pub fn update_sheet_preserving_locked(
        &mut self,
        sheet_id: &str,
        updated_views: FourViews,
        updated_forbid: Vec<String>,
        new_outfit: Option<String>,
    ) -> Result<String, ModelError> {
        let idx = self
            .sheets
            .iter()
            .position(|s| s.id == sheet_id)
            .ok_or_else(|| ModelError::Validation(format!("unknown sheet '{sheet_id}'")))?;

        if !self.sheets[idx].locked {
            let sheet = &mut self.sheets[idx];
            sheet.views = updated_views;
            sheet.forbid = updated_forbid;
            if let Some(outfit) = new_outfit {
                sheet.outfit = outfit;
            }
            return Ok(sheet.id.clone());
        }

        let new_id = self.next_sheet_version_id(sheet_id);
        let old = self.sheets[idx].clone();
        let new_sheet = Sheet {
            id: new_id.clone(),
            character_id: old.character_id,
            age: old.age,
            display_name: old.display_name,
            age_label: old.age_label,
            outfit: new_outfit.unwrap_or(old.outfit),
            views: updated_views,
            forbid: updated_forbid,
            locked: false,
        };
        self.sheets.push(new_sheet);

        for shot in &mut self.shots {
            for sid in &mut shot.sheet_ids {
                if sid == sheet_id {
                    *sid = new_id.clone();
                }
            }
        }
        Ok(new_id)
    }

    fn next_sheet_version_id(&self, sheet_id: &str) -> String {
        let (base, mut n) = split_version_suffix(sheet_id);
        loop {
            let candidate = format!("{base}_v{n}");
            if !self.sheets.iter().any(|s| s.id == candidate) {
                return candidate;
            }
            n = n.saturating_add(1);
        }
    }
}

fn split_version_suffix(sheet_id: &str) -> (&str, u32) {
    if let Some((prefix, suffix)) = sheet_id.rsplit_once("_v") {
        if !prefix.is_empty() && !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(num) = suffix.parse::<u32>() {
                return (prefix, num.saturating_add(1));
            }
        }
    }
    (sheet_id, 2)
}
