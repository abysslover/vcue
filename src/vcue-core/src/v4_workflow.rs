//! Core v0.0.4 workspace IO, atomic project+history pair persistence, shot approval,
//! and persistent undo/redo. Repair splicing lives in `v4_repair` and export lives in `v4_export`.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_audio::read_wav_header;
use vcue_model::{
    sha256_bytes, Line, ProjectHistoryV4, ProjectV4, ShotLineRef, HISTORY_V4_FILENAME,
    PROJECT_V4_FILENAME, SCHEMA_HISTORY_V4,
};

pub use crate::v4_crud::{
    add_character_sheet_to_project, add_line_to_project, add_shot_to_project,
    adjust_shot_duration, create_blank_v4_project, delete_line_from_project,
    delete_shot_from_project, move_shot_in_project,
};

pub use crate::v4_export::{
    export_v4_chapter, export_v4_chapter_for_part, export_v4_chapter_with_cancel,
    export_v4_chapter_with_mode, export_v4_chapter_with_options, ChapterExportReport, ExportMode,
    V4ExportReport,
};
pub use crate::v4_repair::{
    acknowledge_seam_warning_for_take_v4, acknowledge_seam_warning_v4, adopt_repair_candidate,
    allocate_next_candidate_take_id, allocate_next_repair_id,
    apply_adopt_repair_candidate_in_memory, create_repair_and_splice_candidate,
    create_repair_and_splice_candidate_with_cancel, mark_seam_reviewed,
    merge_detached_splice_in_memory, merge_detached_splice_result, plan_repair_id_for_upsert,
    run_repair_splice_detached, upsert_or_fork_repair, validate_repair_keyframe_on_disk,
    CandidateBuildReport, DetachedSpliceResult,
};
pub use crate::v4_workspace_merge::{
    apply_redo_preserving_media, apply_undo_preserving_media, is_automated_registration_undo_label,
    preserve_media_on_history_restore, save_v4_workspace_pair_merging_disk,
    save_v4_workspace_pair_merging_disk_no_fsync,
    save_v4_workspace_pair_merging_disk_with_report,
    save_v4_workspace_pair_merging_disk_with_timeout, workspace_project_sha256,
};
use crate::v4_workspace_merge::WorkspaceLockGuard;

pub(crate) fn resolve_workspace_path(root: &Path, rel_or_abs: &str) -> PathBuf {
    let p = Path::new(rel_or_abs);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        root.join(p)
    }
}

/// Load and validate `vcue_project.json` and `vcue_history.json` from `root`.
/// Never writes or overwrites files on load (corrupt files fail cleanly).
pub fn load_v4_workspace(root: &Path) -> Result<(ProjectV4, ProjectHistoryV4), String> {
    let project_path = root.join(PROJECT_V4_FILENAME);
    let project = ProjectV4::load(&project_path)
        .map_err(|e| format!("failed to load {}: {e}", project_path.display()))?;
    project
        .validate()
        .map_err(|e| format!("invalid project {}: {e}", project_path.display()))?;

    let history_path = root.join(HISTORY_V4_FILENAME);
    let history = if history_path.exists() {
        ProjectHistoryV4::load(&history_path)
            .map_err(|e| format!("failed to load {}: {e}", history_path.display()))?
    } else {
        ProjectHistoryV4::new()
    };

    Ok((project, history))
}

/// If `vcue_history.json` exists in `root` and fails [`ProjectHistoryV4::load`], copies its
/// exact original bytes atomically to a non-clobbering backup file
/// `vcue_history.json.corrupt.<timestamp_ms>` and returns `Ok(Some(backup_path))`.
/// Returns `Ok(None)` when `vcue_history.json` is absent or valid.
pub fn backup_corrupt_history(root: &Path) -> Result<Option<PathBuf>, String> {
    let history_path = root.join(HISTORY_V4_FILENAME);
    if !history_path.exists() {
        return Ok(None);
    }
    if ProjectHistoryV4::load(&history_path).is_ok() {
        return Ok(None);
    }

    let raw_bytes = fs::read(&history_path)
        .map_err(|e| format!("failed to read corrupt {}: {e}", history_path.display()))?;
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut seq = 0u32;
    let backup_path = loop {
        let name = if seq == 0 {
            format!("{HISTORY_V4_FILENAME}.corrupt.{ts_ms}")
        } else {
            format!("{HISTORY_V4_FILENAME}.corrupt.{ts_ms}.{seq}")
        };
        let candidate = root.join(name);
        if !candidate.exists() {
            break candidate;
        }
        seq = seq.saturating_add(1);
    };

    restore_bytes_atomic(&backup_path, &raw_bytes, true)?;
    Ok(Some(backup_path))
}

/// Load and validate `vcue_project.json`, recovering gracefully from a corrupt
/// `vcue_history.json` by first backing up the corrupt file to
/// `vcue_history.json.corrupt.<timestamp_ms>` and returning a user-visible warning message.
pub fn load_v4_workspace_recovering_history(
    root: &Path,
) -> Result<(ProjectV4, ProjectHistoryV4, Option<String>), String> {
    let (project, history, warning, _sha) = load_v4_workspace_recovering_history_with_sha(root)?;
    Ok((project, history, warning))
}

/// Same as [`load_v4_workspace_recovering_history`], and also returns the SHA-256 hex digest of
/// the **exact raw bytes** parsed into `ProjectV4` so concurrent writers replacing
/// `vcue_project.json` right after the read are always detected by subsequent disk-merge saves.
pub fn load_v4_workspace_recovering_history_with_sha(
    root: &Path,
) -> Result<(ProjectV4, ProjectHistoryV4, Option<String>, String), String> {
    let project_path = root.join(PROJECT_V4_FILENAME);
    let raw_bytes = fs::read(&project_path)
        .map_err(|e| format!("failed to load {}: {e}", project_path.display()))?;
    let project_sha = sha256_bytes(&raw_bytes);
    let project: ProjectV4 = serde_json::from_slice(&raw_bytes)
        .map_err(|e| format!("failed to load {}: {e}", project_path.display()))?;
    project
        .validate()
        .map_err(|e| format!("invalid project {}: {e}", project_path.display()))?;

    let history_path = root.join(HISTORY_V4_FILENAME);
    if !history_path.exists() {
        return Ok((project, ProjectHistoryV4::new(), None, project_sha));
    }

    match ProjectHistoryV4::load(&history_path) {
        Ok(history) => Ok((project, history, None, project_sha)),
        Err(hist_err) => {
            let backup = backup_corrupt_history(root)?;
            let warning = match backup {
                Some(ref bp) => format!(
                    "손상된 {} 파일을 '{}'에 백업하고 새 이력으로 복구했습니다: {hist_err}",
                    HISTORY_V4_FILENAME,
                    bp.display()
                ),
                None => format!(
                    "손상된 {} 파일을 새 이력으로 복구했습니다: {hist_err}",
                    HISTORY_V4_FILENAME
                ),
            };
            Ok((project, ProjectHistoryV4::new(), Some(warning), project_sha))
        }
    }
}

fn restore_bytes_atomic(path: &Path, bytes: &[u8], fsync_inline: bool) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("vcue_project.json");
    let tmp_path = parent.join(format!(".{file_name}.rollback.{}.tmp", std::process::id()));
    let mut f = File::create(&tmp_path)
        .map_err(|e| format!("create rollback tmp {}: {e}", tmp_path.display()))?;
    if let Err(e) = f.write_all(bytes).and_then(|()| if fsync_inline { f.sync_all() } else { Ok(()) }) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("write rollback tmp {}: {e}", tmp_path.display()));
    }
    drop(f);
    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("rename rollback tmp to {}: {e}", path.display()));
    }
    Ok(())
}

/// Validate `project` and `history`, then atomically save `vcue_project.json` and
/// `vcue_history.json` as a consistent pair under `work/.vcue_workspace.lock`. If saving
/// `vcue_history.json` fails, restores the previous `vcue_project.json` backup so project
/// and history never drift.
pub fn save_v4_workspace_pair(
    root: &Path,
    project: &ProjectV4,
    history: &ProjectHistoryV4,
) -> Result<(), String> {
    save_v4_workspace_pair_with_fsync(root, project, history, true).map(|_| ())
}

pub(crate) fn save_v4_workspace_pair_with_fsync(
    root: &Path,
    project: &ProjectV4,
    history: &ProjectHistoryV4,
    fsync_inline: bool,
) -> Result<Vec<PathBuf>, String> {
    project
        .validate()
        .map_err(|e| format!("refusing to save invalid project: {e}"))?;
    if history.schema != SCHEMA_HISTORY_V4 {
        return Err(format!(
            "refusing to save invalid history schema '{}', expected '{}'",
            history.schema, SCHEMA_HISTORY_V4
        ));
    }
    fs::create_dir_all(root)
        .map_err(|e| format!("create workspace dir {}: {e}", root.display()))?;
    let _lock = WorkspaceLockGuard::acquire(root)?;
    save_v4_workspace_pair_unlocked_with_fsync(root, project, history, fsync_inline)
}

pub(crate) fn save_v4_workspace_pair_unlocked(
    root: &Path,
    project: &ProjectV4,
    history: &ProjectHistoryV4,
) -> Result<(), String> {
    save_v4_workspace_pair_unlocked_with_fsync(root, project, history, true).map(|_| ())
}

pub(crate) fn save_v4_workspace_pair_unlocked_with_fsync(
    root: &Path,
    project: &ProjectV4,
    history: &ProjectHistoryV4,
    fsync_inline: bool,
) -> Result<Vec<PathBuf>, String> {
    project
        .validate()
        .map_err(|e| format!("refusing to save invalid project: {e}"))?;
    if history.schema != SCHEMA_HISTORY_V4 {
        return Err(format!(
            "refusing to save invalid history schema '{}', expected '{}'",
            history.schema, SCHEMA_HISTORY_V4
        ));
    }
    fs::create_dir_all(root)
        .map_err(|e| format!("create workspace dir {}: {e}", root.display()))?;

    let project_path = root.join(PROJECT_V4_FILENAME);
    let history_path = root.join(HISTORY_V4_FILENAME);

    let prev_project_bytes = if project_path.is_file() {
        Some(
            fs::read(&project_path)
                .map_err(|e| format!("read backup {}: {e}", project_path.display()))?,
        )
    } else {
        None
    };

    let proj_res = if fsync_inline {
        project.save_atomic(&project_path)
    } else {
        project.save_atomic_no_fsync(&project_path)
    };
    proj_res.map_err(|e| format!("save {}: {e}", project_path.display()))?;

    let written_snaps = match if fsync_inline {
        history.save_atomic(&history_path).map(|_| Vec::new())
    } else {
        history.save_atomic_no_fsync(&history_path).map(|(_, snaps)| snaps)
    } {
        Ok(snaps) => snaps,
        Err(hist_err) => {
            let rollback_err = match prev_project_bytes {
                Some(bytes) => restore_bytes_atomic(&project_path, &bytes, fsync_inline).err(),
                None => fs::remove_file(&project_path).err().map(|e| e.to_string()),
            };
            return match rollback_err {
                Some(rb) => Err(format!(
                    "save {}: {hist_err} (project rollback failed: {rb})",
                    history_path.display()
                )),
                None => Err(format!(
                    "save {}: {hist_err} (rolled back {})",
                    history_path.display(),
                    project_path.display()
                )),
            };
        }
    };

    let mut sync_paths = written_snaps;
    if !sync_paths.is_empty() {
        sync_paths.push(root.join("work/history"));
    }
    sync_paths.push(project_path);
    sync_paths.push(history_path);
    sync_paths.push(root.to_path_buf());
    Ok(sync_paths)
}

/// Backward-compatible alias delegating to [`save_v4_workspace_pair`].
pub fn save_v4_workspace(
    root: &Path,
    project: &ProjectV4,
    history: &ProjectHistoryV4,
) -> Result<(), String> {
    save_v4_workspace_pair(root, project, history)
}

/// Verify that `take_id`'s on-disk MP4 exists and matches its recorded `video.sha256`
/// before allowing approval (blocks missing or tampered/swapped MP4s across CLI, Web, and GUI).
pub fn verify_take_video_for_approval(
    root: &Path,
    project: &ProjectV4,
    take_id: &str,
) -> Result<(), String> {
    let take = project
        .take(take_id)
        .ok_or_else(|| format!("selected take '{take_id}' not found"))?;
    let abs = resolve_workspace_path(root, &take.video.path);
    if !abs.is_file() {
        return Err(format!(
            "cannot approve take '{take_id}': video file missing on disk ({})",
            take.video.path
        ));
    }
    let actual_sha = vcue_model::sha256_file(&abs).map_err(|e| {
        format!(
            "cannot approve take '{take_id}': failed to read video file '{}': {e}",
            take.video.path
        )
    })?;
    if actual_sha != take.video.sha256 {
        return Err(format!(
            "cannot approve take '{take_id}': video file modified on disk (SHA-256 mismatch: expected {}, actual {})",
            take.video.sha256, actual_sha
        ));
    }
    Ok(())
}

/// Apply shot selected-take approval in memory (validating shot/take ownership and pushing undo).
/// Returns `(approved_take_id, changed)` where `changed == false` if already approved.
pub fn apply_approve_selected_take_in_memory(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_id: &str,
) -> Result<(String, bool), String> {
    let shot = project
        .shot(shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?
        .clone();
    let sel_id = shot
        .selected_take_id
        .clone()
        .ok_or_else(|| format!("shot '{shot_id}' has no selected_take_id to approve"))?;
    let take = project
        .take(&sel_id)
        .ok_or_else(|| format!("selected take '{sel_id}' not found"))?;
    if take.shot_id != shot_id {
        return Err(format!(
            "selected take '{sel_id}' belongs to shot '{}', not '{shot_id}'",
            take.shot_id
        ));
    }
    if shot.is_selected_approved() {
        return Ok((sel_id, false));
    }

    let pre_snapshot = project.clone();
    history.push_undo(format!("샷 승인: {} ({sel_id})", shot.id), pre_snapshot);
    if let Some(s) = project.shot_mut(shot_id) {
        s.approved_take_id = Some(sel_id.clone());
    }
    Ok((sel_id, true))
}

/// Verify the selected take's on-disk MP4 SHA-256 and then apply approval in memory.
pub fn apply_approve_selected_take_verified_in_memory(
    root: &Path,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_id: &str,
) -> Result<(String, bool), String> {
    let sel_id = project
        .shot(shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?
        .selected_take_id
        .clone()
        .ok_or_else(|| format!("shot '{shot_id}' has no selected_take_id to approve"))?;
    verify_take_video_for_approval(root, project, &sel_id)?;
    apply_approve_selected_take_in_memory(project, history, shot_id)
}

/// Approve the currently selected take on `shot_id` (making `shot.is_selected_approved() == true`),
/// verifying on-disk MP4 SHA-256, pushing an undo snapshot, and atomically saving
/// `vcue_project.json` + `vcue_history.json`.
pub fn approve_selected_take(
    root: &Path,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_id: &str,
) -> Result<String, String> {
    let (sel_id, changed) =
        apply_approve_selected_take_verified_in_memory(root, project, history, shot_id)?;
    if changed {
        save_v4_workspace_pair(root, project, history)?;
    }
    Ok(sel_id)
}

/// Restore the latest non-automated undo snapshot from `history`, preserving all existing
/// takes/repairs/keyframes, and atomically persist both `vcue_project.json` and
/// `vcue_history.json` (works identically across process restarts).
pub fn undo_v4(
    root: &Path,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
) -> Result<String, String> {
    let old_history = history.clone();
    let Some((label, _epoch, restored)) = apply_undo_preserving_media(project, history) else {
        *history = old_history;
        return Err("되돌릴 작업 이력이 없습니다".to_string());
    };
    if let Err(e) = restored.validate() {
        *history = old_history;
        return Err(format!("undo snapshot failed validation: {e}"));
    }
    *project = restored;
    save_v4_workspace_pair(root, project, history)?;
    Ok(label)
}

/// Restore the latest non-automated redo snapshot from `history`, preserving all existing
/// takes/repairs/keyframes, and atomically persist both `vcue_project.json` and
/// `vcue_history.json`.
pub fn redo_v4(
    root: &Path,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
) -> Result<String, String> {
    let old_history = history.clone();
    let Some((label, _epoch, restored)) = apply_redo_preserving_media(project, history) else {
        *history = old_history;
        return Err("다시 실행할 작업 이력이 없습니다".to_string());
    };
    if let Err(e) = restored.validate() {
        *history = old_history;
        return Err(format!("redo snapshot failed validation: {e}"));
    }
    *project = restored;
    save_v4_workspace_pair(root, project, history)?;
    Ok(label)
}

/// Idempotently assign `line_id` to `shot_id` at `offset_frames`.
/// Returns `Ok(true)` if newly added, `Ok(false)` if already assigned to `shot_id`,
/// or `Err` if either `shot_id` or `line_id` does not exist in `project`.
pub fn assign_line_to_shot(
    project: &mut ProjectV4,
    shot_id: &str,
    line_id: &str,
    offset_frames: u32,
) -> Result<bool, String> {
    if project.line(line_id).is_none() {
        return Err(format!("unknown line_id '{line_id}'"));
    }
    let shot = project
        .shot_mut(shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?;
    if shot.lines.iter().any(|lr| lr.line_id == line_id) {
        return Ok(false);
    }
    shot.lines.push(ShotLineRef {
        line_id: line_id.to_string(),
        offset_frames,
    });
    Ok(true)
}

/// Remove `line_id` from `shot_id`'s assigned lines.
/// Returns `Ok(true)` if removed, `Ok(false)` if it was not assigned to `shot_id`,
/// or `Err` if `shot_id` does not exist in `project`.
pub fn unassign_line_from_shot(
    project: &mut ProjectV4,
    shot_id: &str,
    line_id: &str,
) -> Result<bool, String> {
    let shot = project
        .shot_mut(shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?;
    let before = shot.lines.len();
    shot.lines.retain(|lr| lr.line_id != line_id);
    Ok(shot.lines.len() < before)
}

/// Compute a line's attached WAV duration in whole frames (`ceil(duration_sec * fps).max(1)`).
/// Returns `None` if `line.audio` is absent or the WAV header cannot be read.
pub fn line_audio_duration_frames(root: &Path, line: &Line, fps: u32) -> Option<u32> {
    let audio = line.audio.as_ref()?;
    let wav_abs = resolve_workspace_path(root, &audio.path);
    let header = read_wav_header(&wav_abs).ok()?;
    let eff_fps = fps.max(1) as f64;
    let frames = (header.duration_sec() * eff_fps).ceil();
    if !frames.is_finite() || frames <= 1.0 {
        Some(1)
    } else if frames >= (u32::MAX as f64) {
        Some(u32::MAX)
    } else {
        Some((frames as u32).max(1))
    }
}

/// Compute the next non-overlapping line offset (in frames) inside `shot_id`.
/// Uses each existing assigned line's WAV duration, falling back to `project.chapter.fps.max(1)`
/// when a line has no audio yet. Returns `0` if `shot_id` is empty or unknown.
pub fn next_free_line_offset_frames(root: &Path, project: &ProjectV4, shot_id: &str) -> u32 {
    let Some(shot) = project.shot(shot_id) else {
        return 0;
    };
    if shot.lines.is_empty() {
        return 0;
    }
    let fps = project.chapter.fps.max(1);
    let mut max_end = 0u32;
    for line_ref in &shot.lines {
        let dur = project
            .line(&line_ref.line_id)
            .and_then(|line| line_audio_duration_frames(root, line, fps))
            .unwrap_or(fps);
        let end = line_ref.offset_frames.saturating_add(dur);
        if end > max_end {
            max_end = end;
        }
    }
    max_end
}

/// Return the first shot ID that currently references `line_id` (checking chapter timeline order
/// first, then any remaining shots in `project.shots`).
pub fn line_assigned_shot_id(project: &ProjectV4, line_id: &str) -> Option<String> {
    for sid in &project.chapter.shot_ids {
        if let Some(shot) = project.shot(sid) {
            if shot.lines.iter().any(|lr| lr.line_id == line_id) {
                return Some(shot.id.clone());
            }
        }
    }
    project
        .shots
        .iter()
        .find(|shot| shot.lines.iter().any(|lr| lr.line_id == line_id))
        .map(|shot| shot.id.clone())
}

/// Update `offset_frames` for an existing `(shot_id, line_id)` assignment.
/// Returns `Ok(true)` if changed, `Ok(false)` if unchanged, or `Err` if the shot or assignment
/// does not exist.
pub fn set_shot_line_offset(
    project: &mut ProjectV4,
    shot_id: &str,
    line_id: &str,
    offset_frames: u32,
) -> Result<bool, String> {
    let shot = project
        .shot_mut(shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?;
    let Some(line_ref) = shot.lines.iter_mut().find(|lr| lr.line_id == line_id) else {
        return Err(format!(
            "line '{line_id}' is not assigned to shot '{shot_id}'"
        ));
    };
    if line_ref.offset_frames == offset_frames {
        return Ok(false);
    }
    line_ref.offset_frames = offset_frames;
    Ok(true)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineTimingViolation {
    pub shot_id: String,
    pub message_ko: String,
}

/// Validate chapter-wide dialogue line assignments and audio timing constraints:
/// 1) Duplicate `line_id` assignment (within the same shot or across multiple shots).
/// 2) Assigned line with valid WAV whose `offset_frames + dur_f > shot.duration_frames`.
/// 3) Overlapping voice audio spans within the same shot.
pub fn validate_chapter_line_timings(root: &Path, project: &ProjectV4) -> Vec<LineTimingViolation> {
    let mut violations = Vec::new();
    let fps = project.chapter.fps.max(1);

    // 1. Duplicate line assignment across all shots (chapter order first, then any extra shots).
    let mut seen_shots = BTreeSet::new();
    let mut ordered_shots: Vec<&vcue_model::Shot> = Vec::with_capacity(project.shots.len());
    for sid in &project.chapter.shot_ids {
        if seen_shots.insert(sid.as_str()) {
            if let Some(shot) = project.shot(sid) {
                ordered_shots.push(shot);
            }
        }
    }
    for shot in &project.shots {
        if seen_shots.insert(shot.id.as_str()) {
            ordered_shots.push(shot);
        }
    }

    let mut line_assignments: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for shot in &ordered_shots {
        for line_ref in &shot.lines {
            line_assignments
                .entry(line_ref.line_id.as_str())
                .or_default()
                .push(shot.id.clone());
        }
    }
    for (line_id, shot_ids) in line_assignments {
        if shot_ids.len() > 1 {
            violations.push(LineTimingViolation {
                shot_id: shot_ids[0].clone(),
                message_ko: format!(
                    "동일 대사 '{}'가 여러 샷에 중복 배정되었습니다 ({})",
                    line_id,
                    shot_ids.join(", ")
                ),
            });
        }
    }

    // 2 & 3. Per-shot duration overflow and voice overlap checks across chapter.shot_ids.
    for sid in &project.chapter.shot_ids {
        let Some(shot) = project.shot(sid) else {
            continue;
        };
        let mut timed: Vec<(u32, u32, String)> = Vec::new();
        for line_ref in &shot.lines {
            let Some(line) = project.line(&line_ref.line_id) else {
                continue;
            };
            let Some(dur_f) = line_audio_duration_frames(root, line, fps) else {
                continue;
            };
            let end_f = line_ref.offset_frames.saturating_add(dur_f);
            if end_f > shot.duration_frames {
                violations.push(LineTimingViolation {
                    shot_id: shot.id.clone(),
                    message_ko: format!(
                        "샷 '{}'의 대사 '{}'({}..{}f)가 샷 길이({}f)를 초과합니다",
                        shot.id, line.id, line_ref.offset_frames, end_f, shot.duration_frames
                    ),
                });
            }
            timed.push((line_ref.offset_frames, end_f, line.id.clone()));
        }

        timed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.2.cmp(&b.2)));
        let mut active: Option<(u32, u32, String)> = None;
        for (start_f, end_f, line_id) in timed {
            if let Some((prev_start, prev_end, ref prev_id)) = active {
                if prev_end > start_f {
                    violations.push(LineTimingViolation {
                        shot_id: shot.id.clone(),
                        message_ko: format!(
                            "샷 '{}'에서 대사 '{}'({}..{}f)와 '{}'({}..{}f) 음성이 겹칩니다",
                            shot.id, prev_id, prev_start, prev_end, line_id, start_f, end_f
                        ),
                    });
                }
                if end_f > prev_end {
                    active = Some((start_f, end_f, line_id));
                }
            } else {
                active = Some((start_f, end_f, line_id));
            }
        }
    }

    violations
}

/// Safely edit `line.text`, preserving legacy audio staleness detection and clearing any stale
/// `line.tts_text` pronunciation override so TTS never reads outdated text.
/// Returns `false` if `line.text == new_text`.
pub fn update_line_text_safely(line: &mut Line, new_text: String) -> bool {
    if line.text == new_text {
        return false;
    }
    let old = line.text.clone();
    line.mark_text_edited_from_legacy(&old);
    line.text = new_text;
    line.tts_text = None;
    true
}
