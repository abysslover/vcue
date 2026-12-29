//! Persistent undo/redo history, UI session state, and seam-review adoption guard
//! stored in `vcue_history.json` (`vcue.history/v4`), kept strictly separate from `ProjectV4`.
//!
//! Snapshots are externalized into compact content-addressed JSON files under
//! `work/history/snap_<sha256_16>.json` so `vcue_history.json` remains only a few KiB.

use crate::io::{
    load_json, save_json_atomic, save_json_atomic_no_fsync, sha256_bytes,
    write_bytes_atomic_with_fsync, SaveReport,
};
use crate::v4::{ProjectV4, Repair, RepairAfter, Take};
use crate::{ModelError, ModelResult};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const SCHEMA_HISTORY_V4: &str = "vcue.history/v4";
pub const HISTORY_V4_FILENAME: &str = "vcue_history.json";
pub const MAX_UNDO_ENTRIES: usize = 32;
const HISTORY_SNAP_REL_DIR: &str = "work/history";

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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryEntry {
    pub label: String,
    #[serde(default, alias = "project", skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<ProjectV4>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_file: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub created_take_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub created_repair_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub created_first_frame_ids: Vec<String>,
    #[serde(skip)]
    pub epoch: u64,
}

/// Result of popping an entry from `undo_stack` or `redo_stack`, carrying the IDs of any
/// media entities explicitly created by that user action so Undo reverts only those IDs.
#[derive(Debug, Clone)]
pub struct UndoRedoPop {
    pub label: String,
    pub epoch: u64,
    pub restored: ProjectV4,
    pub created_take_ids: Vec<String>,
    pub created_repair_ids: Vec<String>,
    pub created_first_frame_ids: Vec<String>,
}

impl PartialEq for HistoryEntry {
    fn eq(&self, other: &Self) -> bool {
        self.label == other.label
            && self.snapshot == other.snapshot
            && self.snapshot_file == other.snapshot_file
    }
}

impl HistoryEntry {
    pub fn new(label: impl Into<String>, snapshot: ProjectV4) -> Self {
        Self::new_with_epoch(label, snapshot, 0)
    }

    pub fn new_with_epoch(label: impl Into<String>, snapshot: ProjectV4, epoch: u64) -> Self {
        Self {
            label: label.into(),
            snapshot: Some(snapshot),
            snapshot_file: None,
            created_take_ids: Vec::new(),
            created_repair_ids: Vec::new(),
            created_first_frame_ids: Vec::new(),
            epoch,
        }
    }

    /// Resolves this entry's `ProjectV4` snapshot from inline memory or `snapshot_file`
    /// relative to `workspace_dir`.
    pub fn resolve_snapshot(&self, workspace_dir: Option<&Path>) -> Option<ProjectV4> {
        if let Some(ref proj) = self.snapshot {
            return Some(proj.clone());
        }
        let rel = self.snapshot_file.as_deref()?;
        let root = workspace_dir?;
        ProjectV4::load(root.join(rel)).ok()
    }

    pub(crate) fn resolve_snapshot_cow(&self, workspace_dir: Option<&Path>) -> Option<Cow<'_, ProjectV4>> {
        if let Some(ref proj) = self.snapshot {
            return Some(Cow::Borrowed(proj));
        }
        let rel = self.snapshot_file.as_deref()?;
        let root = workspace_dir?;
        ProjectV4::load(root.join(rel)).ok().map(Cow::Owned)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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
    #[serde(skip)]
    pub workspace_dir: Option<PathBuf>,
    #[serde(skip)]
    pub current_epoch: u64,
}

impl PartialEq for ProjectHistoryV4 {
    fn eq(&self, other: &Self) -> bool {
        self.schema == other.schema
            && self.undo_stack == other.undo_stack
            && self.redo_stack == other.redo_stack
            && self.selected_shot_id == other.selected_shot_id
            && self.playhead_frame == other.playhead_frame
            && self.seam_reviews == other.seam_reviews
            && self.active_repair_id == other.active_repair_id
            && self.next_take_seq == other.next_take_seq
            && self.next_repair_seq == other.next_repair_seq
            && self.next_asset_seq == other.next_asset_seq
            && self.interrupted_job_note == other.interrupted_job_note
            && self.source_plan_path == other.source_plan_path
    }
}

impl Default for ProjectHistoryV4 {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Serialize)]
struct PersistedHistoryEntry<'a> {
    label: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    snapshot: Option<&'a ProjectV4>,
    #[serde(skip_serializing_if = "Option::is_none")]
    snapshot_file: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    created_take_ids: &'a Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    created_repair_ids: &'a Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    created_first_frame_ids: &'a Vec<String>,
}

#[derive(Serialize)]
struct PersistedHistoryView<'a> {
    schema: &'a str,
    undo_stack: Vec<PersistedHistoryEntry<'a>>,
    redo_stack: Vec<PersistedHistoryEntry<'a>>,
    selected_shot_id: &'a Option<String>,
    playhead_frame: u32,
    seam_reviews: &'a BTreeMap<String, SeamReviewProgress>,
    active_repair_id: &'a Option<String>,
    next_take_seq: u64,
    next_repair_seq: u64,
    next_asset_seq: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    interrupted_job_note: &'a Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_plan_path: &'a Option<String>,
}

fn externalize_entry<'a>(
    entry: &'a HistoryEntry,
    parent: &Path,
    snap_dir_ready: &mut bool,
    referenced: &mut BTreeSet<String>,
    fsync_inline: bool,
    written_snaps: &mut Vec<PathBuf>,
) -> ModelResult<PersistedHistoryEntry<'a>> {
    if let Some(ref rel) = entry.snapshot_file {
        let abs = parent.join(rel);
        if let Some(ref proj) = entry.snapshot {
            if !abs.exists() {
                let bytes = serde_json::to_vec(proj)?;
                write_bytes_atomic_with_fsync(&abs, &bytes, fsync_inline)?;
                written_snaps.push(abs);
            }
        }
        referenced.insert(rel.clone());
        return Ok(PersistedHistoryEntry {
            label: &entry.label,
            snapshot: None,
            snapshot_file: Some(rel.clone()),
            created_take_ids: &entry.created_take_ids,
            created_repair_ids: &entry.created_repair_ids,
            created_first_frame_ids: &entry.created_first_frame_ids,
        });
    }

    if let Some(ref proj) = entry.snapshot {
        if !*snap_dir_ready {
            let snap_dir = parent.join(HISTORY_SNAP_REL_DIR);
            fs::create_dir_all(&snap_dir).map_err(|source| ModelError::Io {
                path: snap_dir.display().to_string(),
                source,
            })?;
            *snap_dir_ready = true;
        }
        let bytes = serde_json::to_vec(proj)?;
        let hex = sha256_bytes(&bytes);
        let rel = format!("{HISTORY_SNAP_REL_DIR}/snap_{}.json", &hex[..16]);
        let snap_abs = parent.join(&rel);
        if !snap_abs.exists() {
            write_bytes_atomic_with_fsync(&snap_abs, &bytes, fsync_inline)?;
            written_snaps.push(snap_abs);
        }
        referenced.insert(rel.clone());
        return Ok(PersistedHistoryEntry {
            label: &entry.label,
            snapshot: None,
            snapshot_file: Some(rel),
            created_take_ids: &entry.created_take_ids,
            created_repair_ids: &entry.created_repair_ids,
            created_first_frame_ids: &entry.created_first_frame_ids,
        });
    }

    Ok(PersistedHistoryEntry {
        label: &entry.label,
        snapshot: None,
        snapshot_file: None,
        created_take_ids: &entry.created_take_ids,
        created_repair_ids: &entry.created_repair_ids,
        created_first_frame_ids: &entry.created_first_frame_ids,
    })
}

fn prune_unreferenced_snapshots(parent: &Path, referenced: &BTreeSet<String>) {
    let snap_dir = parent.join(HISTORY_SNAP_REL_DIR);
    let Ok(entries) = fs::read_dir(&snap_dir) else {
        return;
    };
    for ent in entries.flatten() {
        let path = ent.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with("snap_") && name.ends_with(".json") {
            let rel = format!("{HISTORY_SNAP_REL_DIR}/{name}");
            if !referenced.contains(&rel) {
                let _ = fs::remove_file(&path);
            }
        }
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
            workspace_dir: None,
            current_epoch: 0,
        }
    }

    pub fn load(path: impl AsRef<Path>) -> ModelResult<Self> {
        let path = path.as_ref();
        let mut history: Self = load_json(path)?;
        if history.schema != SCHEMA_HISTORY_V4 {
            return Err(ModelError::Validation(format!(
                "invalid history schema '{}', expected '{}'",
                history.schema, SCHEMA_HISTORY_V4
            )));
        }
        history.workspace_dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf);
        Ok(history)
    }

    /// Saves `vcue_history.json` atomically. When `path.parent()` exists and is non-empty,
    /// externalizes inline snapshots into compact content-addressed files under
    /// `work/history/snap_<sha256_16>.json`, writes only tiny references in `vcue_history.json`,
    /// and prunes any unreferenced `snap_*.json` files afterward.
    pub fn save_atomic(&self, path: impl AsRef<Path>) -> ModelResult<SaveReport> {
        self.save_atomic_inner(path.as_ref(), true).map(|(r, _)| r)
    }

    /// Saves `vcue_history.json` and any new externalized snapshots atomically without blocking
    /// `fsync()`, returning the list of newly written snapshot paths for background durability.
    pub fn save_atomic_no_fsync(
        &self,
        path: impl AsRef<Path>,
    ) -> ModelResult<(SaveReport, Vec<PathBuf>)> {
        self.save_atomic_inner(path.as_ref(), false)
    }

    fn save_atomic_inner(
        &self,
        path: &Path,
        fsync_inline: bool,
    ) -> ModelResult<(SaveReport, Vec<PathBuf>)> {
        let parent_opt = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .or(self.workspace_dir.as_deref());

        let Some(parent) = parent_opt else {
            let r = if fsync_inline { save_json_atomic(path, self)? } else { save_json_atomic_no_fsync(path, self)? };
            return Ok((r, Vec::new()));
        };

        let mut snap_dir_ready = false;
        let mut referenced = BTreeSet::new();
        let mut written_snaps = Vec::new();
        let mut undo_view = Vec::with_capacity(self.undo_stack.len());
        for entry in &self.undo_stack {
            undo_view.push(externalize_entry(entry, parent, &mut snap_dir_ready, &mut referenced, fsync_inline, &mut written_snaps)?);
        }
        let mut redo_view = Vec::with_capacity(self.redo_stack.len());
        for entry in &self.redo_stack {
            redo_view.push(externalize_entry(entry, parent, &mut snap_dir_ready, &mut referenced, fsync_inline, &mut written_snaps)?);
        }

        let persisted = PersistedHistoryView {
            schema: &self.schema,
            undo_stack: undo_view,
            redo_stack: redo_view,
            selected_shot_id: &self.selected_shot_id,
            playhead_frame: self.playhead_frame,
            seam_reviews: &self.seam_reviews,
            active_repair_id: &self.active_repair_id,
            next_take_seq: self.next_take_seq,
            next_repair_seq: self.next_repair_seq,
            next_asset_seq: self.next_asset_seq,
            interrupted_job_note: &self.interrupted_job_note,
            source_plan_path: &self.source_plan_path,
        };
        let report = if fsync_inline { save_json_atomic(path, &persisted)? } else { save_json_atomic_no_fsync(path, &persisted)? };
        prune_unreferenced_snapshots(parent, &referenced);
        Ok((report, written_snaps))
    }

    /// Monotonically allocates a new take sequence number strictly above `self.next_take_seq`
    /// and above any take count or trailing numeric suffix in `project`, `undo_stack`, or `redo_stack`.
    pub fn allocate_take_seq(&mut self, project: &ProjectV4) -> u64 {
        let mut floor = self.next_take_seq;
        let ws = self.workspace_dir.as_deref();
        for snapshot in std::iter::once(Cow::Borrowed(project))
            .chain(
                self.undo_stack
                    .iter()
                    .filter_map(|e| e.resolve_snapshot_cow(ws)),
            )
            .chain(
                self.redo_stack
                    .iter()
                    .filter_map(|e| e.resolve_snapshot_cow(ws)),
            )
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
        let ws = self.workspace_dir.as_deref();
        for snapshot in std::iter::once(Cow::Borrowed(project))
            .chain(
                self.undo_stack
                    .iter()
                    .filter_map(|e| e.resolve_snapshot_cow(ws)),
            )
            .chain(
                self.redo_stack
                    .iter()
                    .filter_map(|e| e.resolve_snapshot_cow(ws)),
            )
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
        self.undo_stack
            .push(HistoryEntry::new_with_epoch(label, snapshot, self.current_epoch));
        if self.undo_stack.len() > MAX_UNDO_ENTRIES {
            let excess = self.undo_stack.len() - MAX_UNDO_ENTRIES;
            self.undo_stack.drain(0..excess);
        }
        self.redo_stack.clear();
    }

    /// Records on the top `undo_stack` entry which takes, repairs, and first-frames were
    /// created by this user action (diffing `post` against the entry's pre-mutation snapshot).
    pub fn tag_last_undo_created_media(&mut self, post: &ProjectV4) {
        let ws = self.workspace_dir.as_deref();
        let Some(entry) = self.undo_stack.last_mut() else {
            return;
        };
        let (take_ids, repair_ids, kf_ids) = {
            let Some(pre) = entry.resolve_snapshot_cow(ws) else {
                return;
            };
            let take_ids: Vec<String> = post
                .takes
                .iter()
                .filter(|t| pre.take(&t.id).is_none())
                .map(|t| t.id.clone())
                .collect();
            let repair_ids: Vec<String> = post
                .repairs
                .iter()
                .filter(|r| pre.repair(&r.id).is_none())
                .map(|r| r.id.clone())
                .collect();
            let mut kf_ids = Vec::new();
            for shot in &post.shots {
                let pre_shot = pre.shot(&shot.id);
                for kf in &shot.first_frames {
                    if !pre_shot.is_some_and(|ps| ps.first_frame(&kf.id).is_some()) {
                        kf_ids.push(kf.id.clone());
                    }
                }
            }
            (take_ids, repair_ids, kf_ids)
        };
        entry.created_take_ids = take_ids;
        entry.created_repair_ids = repair_ids;
        entry.created_first_frame_ids = kf_ids;
    }

    /// Pops the latest undo entry with its recording `epoch` and created-media metadata,
    /// pushing `current` onto `redo_stack` (preserving created-media IDs across Redo -> Undo).
    pub fn undo_with_meta(&mut self, current: ProjectV4) -> Option<UndoRedoPop> {
        let idx = self.undo_stack.len().checked_sub(1)?;
        let restored = self.undo_stack[idx].resolve_snapshot(self.workspace_dir.as_deref())?;
        let entry = self.undo_stack.pop()?;
        let mut redo_entry =
            HistoryEntry::new_with_epoch(entry.label.clone(), current, self.current_epoch);
        redo_entry.created_take_ids = entry.created_take_ids.clone();
        redo_entry.created_repair_ids = entry.created_repair_ids.clone();
        redo_entry.created_first_frame_ids = entry.created_first_frame_ids.clone();
        self.redo_stack.push(redo_entry);
        if self.redo_stack.len() > MAX_UNDO_ENTRIES {
            let excess = self.redo_stack.len() - MAX_UNDO_ENTRIES;
            self.redo_stack.drain(0..excess);
        }
        Some(UndoRedoPop {
            label: entry.label,
            epoch: entry.epoch,
            restored,
            created_take_ids: entry.created_take_ids,
            created_repair_ids: entry.created_repair_ids,
            created_first_frame_ids: entry.created_first_frame_ids,
        })
    }

    /// Pops the latest undo entry with its recording `epoch`, pushing `current` onto `redo_stack`.
    pub fn undo_with_epoch(&mut self, current: ProjectV4) -> Option<(String, u64, ProjectV4)> {
        self.undo_with_meta(current)
            .map(|p| (p.label, p.epoch, p.restored))
    }

    /// Pops the latest undo entry, pushing `current` onto `redo_stack`.
    pub fn undo(&mut self, current: ProjectV4) -> Option<(String, ProjectV4)> {
        self.undo_with_epoch(current)
            .map(|(label, _epoch, restored)| (label, restored))
    }

    /// Pops the latest redo entry with its recording `epoch` and created-media metadata,
    /// pushing `current` onto `undo_stack`.
    pub fn redo_with_meta(&mut self, current: ProjectV4) -> Option<UndoRedoPop> {
        let idx = self.redo_stack.len().checked_sub(1)?;
        let restored = self.redo_stack[idx].resolve_snapshot(self.workspace_dir.as_deref())?;
        let entry = self.redo_stack.pop()?;
        let mut undo_entry =
            HistoryEntry::new_with_epoch(entry.label.clone(), current, self.current_epoch);
        undo_entry.created_take_ids = entry.created_take_ids.clone();
        undo_entry.created_repair_ids = entry.created_repair_ids.clone();
        undo_entry.created_first_frame_ids = entry.created_first_frame_ids.clone();
        self.undo_stack.push(undo_entry);
        if self.undo_stack.len() > MAX_UNDO_ENTRIES {
            let excess = self.undo_stack.len() - MAX_UNDO_ENTRIES;
            self.undo_stack.drain(0..excess);
        }
        Some(UndoRedoPop {
            label: entry.label,
            epoch: entry.epoch,
            restored,
            created_take_ids: entry.created_take_ids,
            created_repair_ids: entry.created_repair_ids,
            created_first_frame_ids: entry.created_first_frame_ids,
        })
    }

    /// Pops the latest redo entry with its recording `epoch`, pushing `current` onto `undo_stack`.
    pub fn redo_with_epoch(&mut self, current: ProjectV4) -> Option<(String, u64, ProjectV4)> {
        self.redo_with_meta(current)
            .map(|p| (p.label, p.epoch, p.restored))
    }

    /// Pops the latest redo entry, pushing `current` onto `undo_stack`.
    pub fn redo(&mut self, current: ProjectV4) -> Option<(String, ProjectV4)> {
        self.redo_with_epoch(current)
            .map(|(label, _epoch, restored)| (label, restored))
    }

    /// Enforces mandatory seam-check review (and warning acknowledgement on failed seams)
    /// before adopting a repair candidate take (legacy 2-part key).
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
