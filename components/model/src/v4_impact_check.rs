//! Disk verification context and shot first-frame validation/staleness helpers
//! used by `v4_impact`.

use crate::io::{sha256_file, sha256_file_cancellable};
use crate::v4::{FileRef, Recipe, Shot, FIRST_FRAME_NONE_SENTINEL};
use crate::v4_blocking::SpatialSet;
use crate::v4_tiers::QualityTier;
use crate::ModelError;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone)]
enum DiskReadResult {
    Hash(String),
    Missing,
    IoError(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DiskCheck {
    Ok,
    Missing,
    Changed,
    ReadError(String),
}

pub(crate) struct DiskVerifyContext<'a> {
    root: &'a Path,
    cancel: Option<&'a AtomicBool>,
    hash_cache: BTreeMap<String, DiskReadResult>,
    pub(crate) missing_files: BTreeSet<String>,
    pub(crate) disk_changed_files: BTreeSet<String>,
}

impl<'a> DiskVerifyContext<'a> {
    pub(crate) fn new(root: &'a Path) -> Self {
        Self {
            root,
            cancel: None,
            hash_cache: BTreeMap::new(),
            missing_files: BTreeSet::new(),
            disk_changed_files: BTreeSet::new(),
        }
    }

    pub(crate) fn with_cancel(root: &'a Path, cancel: &'a AtomicBool) -> Self {
        Self {
            root,
            cancel: Some(cancel),
            hash_cache: BTreeMap::new(),
            missing_files: BTreeSet::new(),
            disk_changed_files: BTreeSet::new(),
        }
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancel
            .is_some_and(|c| c.load(Ordering::Relaxed))
    }

    pub(crate) fn check(&mut self, file: &FileRef) -> DiskCheck {
        if self.is_cancelled() {
            return DiskCheck::Ok;
        }
        let result = if let Some(cached) = self.hash_cache.get(&file.path) {
            cached.clone()
        } else {
            let computed = if file.path.is_empty() {
                DiskReadResult::Missing
            } else {
                let abs = self.root.join(&file.path);
                if !abs.exists() {
                    DiskReadResult::Missing
                } else if let Some(cancel) = self.cancel {
                    match sha256_file_cancellable(&abs, cancel) {
                        Ok(Some(sha)) => DiskReadResult::Hash(sha),
                        Ok(None) => return DiskCheck::Ok,
                        Err(ModelError::Io { source, .. })
                            if source.kind() == std::io::ErrorKind::NotFound =>
                        {
                            DiskReadResult::Missing
                        }
                        Err(e) => DiskReadResult::IoError(e.to_string()),
                    }
                } else {
                    match sha256_file(&abs) {
                        Ok(sha) => DiskReadResult::Hash(sha),
                        Err(ModelError::Io { source, .. })
                            if source.kind() == std::io::ErrorKind::NotFound =>
                        {
                            DiskReadResult::Missing
                        }
                        Err(e) => DiskReadResult::IoError(e.to_string()),
                    }
                }
            };
            self.hash_cache.insert(file.path.clone(), computed.clone());
            computed
        };

        match result {
            DiskReadResult::Hash(actual) => {
                if actual == file.sha256 {
                    DiskCheck::Ok
                } else {
                    self.disk_changed_files.insert(file.path.clone());
                    DiskCheck::Changed
                }
            }
            DiskReadResult::Missing => {
                self.missing_files.insert(file.path.clone());
                DiskCheck::Missing
            }
            DiskReadResult::IoError(err) => DiskCheck::ReadError(err),
        }
    }
}

pub(crate) fn validate_spatial_sets(sets: &[SpatialSet]) -> Result<(), ModelError> {
    let mut set_ids = BTreeSet::new();
    for set in sets {
        if set.id.trim().is_empty() {
            return Err(ModelError::Validation(
                "spatial set id must not be empty".to_string(),
            ));
        }
        if !set_ids.insert(set.id.as_str()) {
            return Err(ModelError::Validation(format!(
                "duplicate spatial set id '{}'",
                set.id
            )));
        }
        let mut ref_ids = BTreeSet::new();
        for r in &set.reference_images {
            if r.id.trim().is_empty() {
                return Err(ModelError::Validation(format!(
                    "set '{}' reference_images entry id must not be empty",
                    set.id
                )));
            }
            if !ref_ids.insert(r.id.as_str()) {
                return Err(ModelError::Validation(format!(
                    "set '{}' has duplicate reference_image id '{}'",
                    set.id, r.id
                )));
            }
            if r.path.trim().is_empty() {
                return Err(ModelError::Validation(format!(
                    "set '{}' reference_image '{}' path must not be empty",
                    set.id, r.id
                )));
            }
            if r.label.trim().is_empty() {
                return Err(ModelError::Validation(format!(
                    "set '{}' reference_image '{}' label must not be empty",
                    set.id, r.id
                )));
            }
        }
    }
    Ok(())
}

pub(crate) fn validate_shot_first_frames(shot: &Shot) -> Result<(), ModelError> {
    let mut kf_ids = BTreeSet::new();
    for kf in &shot.first_frames {
        if kf.id.is_empty() {
            return Err(ModelError::Validation(format!(
                "shot '{}' first_frames entry id must not be empty",
                shot.id
            )));
        }
        if !kf_ids.insert(kf.id.as_str()) {
            return Err(ModelError::Validation(format!(
                "shot '{}' has duplicate first_frame id '{}'",
                shot.id, kf.id
            )));
        }
    }
    if let Some(sel) = shot.selected_first_frame_id.as_deref() {
        if !kf_ids.contains(sel) {
            return Err(ModelError::Validation(format!(
                "shot '{}' selected_first_frame_id references unknown candidate '{sel}'",
                shot.id
            )));
        }
    }
    if let Some(app) = shot.approved_first_frame_id.as_deref() {
        if !kf_ids.contains(app) {
            return Err(ModelError::Validation(format!(
                "shot '{}' approved_first_frame_id references unknown candidate '{app}'",
                shot.id
            )));
        }
    }
    Ok(())
}

fn is_keyframe_media_path(path: &str) -> bool {
    let norm = path.replace('\\', "/");
    norm.starts_with("media/keyframes/")
        || norm.contains("/media/keyframes/")
        || norm.starts_with("keyframes/")
        || norm.contains("/keyframes/")
}

pub(crate) fn check_shot_first_frame_stale<'a>(
    shot: &'a Shot,
    recipe: &'a Recipe,
    current_pairs: &mut BTreeSet<(&'a str, &'a str)>,
    drifted_paths: &mut BTreeSet<&'a str>,
    reasons: &mut Vec<String>,
    disk: Option<&mut DiskVerifyContext<'_>>,
) {
    let kf_paths: BTreeSet<&str> = shot
        .first_frames
        .iter()
        .map(|k| k.image.path.as_str())
        .collect();
    let is_kf_input = |inp: &FileRef| -> bool {
        kf_paths.contains(inp.path.as_str()) || is_keyframe_media_path(&inp.path)
    };

    if shot.no_first_frame {
        let mut had_kf = false;
        for inp in &recipe.inputs {
            if is_kf_input(inp) {
                had_kf = true;
                drifted_paths.insert(inp.path.as_str());
            }
        }
        if had_kf {
            reasons.push(format!(
                "first frame changed: shot '{}' switched to text-only (no_first_frame)",
                shot.id
            ));
        }
        return;
    }

    if let Some(approved) = shot.approved_first_frame() {
        current_pairs.insert((approved.image.path.as_str(), approved.image.sha256.as_str()));
        let has_approved = recipe
            .inputs
            .iter()
            .any(|i| i.sha256 == approved.image.sha256);
        if !has_approved {
            for inp in &recipe.inputs {
                if is_kf_input(inp) {
                    drifted_paths.insert(inp.path.as_str());
                }
            }
            reasons.push(format!(
                "first frame changed: {} ({})",
                approved.id, approved.image.path
            ));
        }
        if let Some(disk_ctx) = disk {
            match disk_ctx.check(&approved.image) {
                DiskCheck::Missing => reasons.push(format!(
                    "파일 누락: 첫 프레임 {} ({})",
                    approved.id, approved.image.path
                )),
                DiskCheck::Changed => reasons.push(format!(
                    "디스크 파일 변경됨: 첫 프레임 {} ({})",
                    approved.id, approved.image.path
                )),
                DiskCheck::ReadError(err) => reasons.push(format!(
                    "파일 읽기 오류: 첫 프레임 {} ({}: {err})",
                    approved.id, approved.image.path
                )),
                DiskCheck::Ok => {}
            }
        }
        return;
    }

    let draft_sel = if shot.quality_tier == QualityTier::Draft {
        shot.selected_first_frame()
    } else {
        None
    };
    if let Some(sel) = draft_sel {
        current_pairs.insert((sel.image.path.as_str(), sel.image.sha256.as_str()));
        let has_other_kf = recipe
            .inputs
            .iter()
            .any(|i| is_kf_input(i) && i.sha256 != sel.image.sha256);
        if has_other_kf {
            for inp in &recipe.inputs {
                if is_kf_input(inp) {
                    drifted_paths.insert(inp.path.as_str());
                }
            }
            reasons.push(format!(
                "first frame changed: {} ({})",
                sel.id, sel.image.path
            ));
        }
    } else {
        let mut had_kf = false;
        for inp in &recipe.inputs {
            if is_kf_input(inp) {
                had_kf = true;
                drifted_paths.insert(inp.path.as_str());
            }
        }
        if had_kf {
            reasons.push(format!(
                "first frame changed: shot '{}' has no approved first frame",
                shot.id
            ));
        }
    }
}

/// Checks a take's explicitly recorded `first_frame_sha256` marker (including imported
/// takes with `recipe: None`) against the shot's current approved first frame / text-only
/// mode and verifies the approved first-frame file on disk when `disk` is provided.
pub(crate) fn check_recorded_first_frame_sha_stale(
    shot: &Shot,
    recorded_sha: &str,
    reasons: &mut Vec<String>,
    disk: Option<&mut DiskVerifyContext<'_>>,
) {
    if shot.no_first_frame {
        if recorded_sha != FIRST_FRAME_NONE_SENTINEL {
            reasons.push(format!(
                "first frame changed: shot '{}' switched to text-only (no_first_frame)",
                shot.id
            ));
        }
        return;
    }

    if let Some(approved) = shot.approved_first_frame() {
        if recorded_sha != approved.image.sha256 {
            reasons.push(format!(
                "first frame changed: {} ({})",
                approved.id, approved.image.path
            ));
        }
        if let Some(disk_ctx) = disk {
            match disk_ctx.check(&approved.image) {
                DiskCheck::Missing => reasons.push(format!(
                    "파일 누락: 첫 프레임 {} ({})",
                    approved.id, approved.image.path
                )),
                DiskCheck::Changed => reasons.push(format!(
                    "디스크 파일 변경됨: 첫 프레임 {} ({})",
                    approved.id, approved.image.path
                )),
                DiskCheck::ReadError(err) => reasons.push(format!(
                    "파일 읽기 오류: 첫 프레임 {} ({}: {err})",
                    approved.id, approved.image.path
                )),
                DiskCheck::Ok => {}
            }
        }
        return;
    }

    reasons.push(format!(
        "first frame changed: shot '{}' has no approved first frame",
        shot.id
    ));
}
