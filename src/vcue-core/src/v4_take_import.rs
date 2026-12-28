//! V10/V11 Fast CLI Take Importer (`vcue import-take`).
//!
//! Imports one shot MP4 or an entire directory of `<shot_id>.mp4` clips non-destructively:
//! - Copies into `media/takes/<shot_slug>_imp_{seq:04}.mp4` using `allocate_asset_seq()`
//! - Probes frame count via `vcue_splice::probe_video_info`
//! - Preserves planned `shot.duration_frames` (V3 invariant)
//! - Optional `--changed-only` skips shots whose currently selected take already matches SHA-256
//! - Pushes one Undo snapshot and atomically saves `vcue_project.json` + `vcue_history.json`
//! - Flags matching shot remarks with `fixed_watch_again = Some(true)`

use crate::v4_pipeline_backends::slugify_id;
use crate::v4_remarks_ops::mark_shot_remarks_fixed;
use crate::v4_workflow::{load_v4_workspace, save_v4_workspace_pair};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use vcue_model::{sha256_file, FileRef, ProjectHistoryV4, ProjectV4, Take, TakeOrigin};
use vcue_splice::{find_ffmpeg_bin, probe_video_info};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeImportItem {
    pub shot_id: String,
    pub take_id: String,
    pub video_rel_path: String,
    pub frame_count: u32,
    pub planned_duration_frames: u32,
    pub approved: bool,
    pub remarks_marked_fixed: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeImportSummary {
    pub imported: Vec<TakeImportItem>,
    #[serde(default)]
    pub unchanged_shots: Vec<String>,
    pub skipped_files: Vec<String>,
    pub warnings: Vec<String>,
    pub total_remarks_marked_fixed: usize,
}

fn allocate_unique_import_take_and_rel(
    root: &Path,
    project: &ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_id: &str,
) -> (String, String) {
    let slug = slugify_id(shot_id);
    let take_id = loop {
        let seq = history.allocate_take_seq(project);
        let cand = format!("tk_{slug}_imp_{seq:04}");
        if project.take(&cand).is_none() {
            break cand;
        }
    };
    let rel_path = loop {
        let seq = history.allocate_asset_seq();
        let cand = format!("media/takes/{slug}_imp_{seq:04}.mp4");
        if !root.join(&cand).exists() {
            break cand;
        }
    };
    (take_id, rel_path)
}

fn is_take_unchanged_for_shot(
    project: &ProjectV4,
    shot_id: &str,
    src_video: &Path,
) -> Result<bool, String> {
    if !src_video.is_file() {
        return Err(format!("source video file not found: {}", src_video.display()));
    }
    let Some(shot) = project.shot(shot_id) else {
        return Err(format!("shot '{shot_id}' not found in project"));
    };
    let Some(sel_id) = shot.selected_take_id.as_deref() else {
        return Ok(false);
    };
    let Some(sel_take) = project.take(sel_id) else {
        return Ok(false);
    };
    let src_sha = sha256_file(src_video)
        .map_err(|e| format!("hash source video '{}': {e}", src_video.display()))?;
    Ok(sel_take.video.sha256 == src_sha)
}

#[allow(clippy::too_many_arguments)]
fn import_one_into_loaded(
    root: &Path,
    ffmpeg: &Path,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_id: &str,
    src_video: &Path,
    approve: bool,
    warnings: &mut Vec<String>,
) -> Result<TakeImportItem, String> {
    if !src_video.is_file() {
        return Err(format!("source video file not found: {}", src_video.display()));
    }
    let shot_snapshot = project
        .shot(shot_id)
        .cloned()
        .ok_or_else(|| format!("shot '{shot_id}' not found in project"))?;

    let info = probe_video_info(ffmpeg, src_video)
        .map_err(|e| format!("probe video '{}': {e}", src_video.display()))?;
    let frame_count = info.frame_count.max(1);

    let (take_id, rel_path) =
        allocate_unique_import_take_and_rel(root, project, history, &shot_snapshot.id);
    let dest_abs = root.join(&rel_path);
    if let Some(parent) = dest_abs.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create takes directory {}: {e}", parent.display()))?;
    }
    fs::copy(src_video, &dest_abs)
        .map_err(|e| format!("copy take {} -> {}: {e}", src_video.display(), dest_abs.display()))?;

    let video_ref = FileRef::from_file(&dest_abs, &rel_path)
        .map_err(|e| format!("hash imported take {}: {e}", dest_abs.display()))?;

    let take = Take {
        id: take_id.clone(),
        shot_id: shot_snapshot.id.clone(),
        origin: TakeOrigin::Imported,
        video: video_ref,
        in_frame: 0,
        frame_count,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: Some(shot_snapshot.quality_tier),
        first_frame_sha256: shot_snapshot.current_first_frame_sha256(),
    };
    project
        .append_take(take)
        .map_err(|e| format!("append imported take '{take_id}': {e}"))?;

    if frame_count != shot_snapshot.duration_frames {
        warnings.push(format!(
            "shot '{}': imported take '{}' has {}f vs planned {}f (planned duration preserved)",
            shot_snapshot.id, take_id, frame_count, shot_snapshot.duration_frames
        ));
    }

    if let Some(shot_mut) = project.shot_mut(&shot_snapshot.id) {
        shot_mut.selected_take_id = Some(take_id.clone());
        if approve {
            shot_mut.approved_take_id = Some(take_id.clone());
        }
    }

    Ok(TakeImportItem {
        shot_id: shot_snapshot.id,
        take_id,
        video_rel_path: rel_path,
        frame_count,
        planned_duration_frames: shot_snapshot.duration_frames,
        approved: approve,
        remarks_marked_fixed: 0,
    })
}

/// Import a single MP4 take for `shot_id` with optional `changed_only` SHA-256 skip.
/// Returns `Ok(None)` when `changed_only == true` and the shot's selected take already matches.
pub fn import_take_for_shot_with_options(
    root: &Path,
    shot_id: &str,
    src_video: &Path,
    approve: bool,
    changed_only: bool,
) -> Result<Option<TakeImportItem>, String> {
    let (mut project, mut history) = load_v4_workspace(root)?;
    if changed_only && is_take_unchanged_for_shot(&project, shot_id, src_video)? {
        return Ok(None);
    }

    let ffmpeg = find_ffmpeg_bin().map_err(|e| format!("locate ffmpeg: {e}"))?;
    let pre_snapshot = project.clone();
    let mut warnings = Vec::new();

    let mut item = import_one_into_loaded(
        root,
        &ffmpeg,
        &mut project,
        &mut history,
        shot_id,
        src_video,
        approve,
        &mut warnings,
    )?;

    history.push_undo(format!("import-take: {}", item.shot_id), pre_snapshot);
    save_v4_workspace_pair(root, &project, &history)?;
    item.remarks_marked_fixed = mark_shot_remarks_fixed(root, &item.shot_id)?;
    Ok(Some(item))
}

/// Import a single MP4 take for `shot_id`, preserving `shot.duration_frames` and marking
/// matching open/replied remarks with `fixed_watch_again = Some(true)`.
pub fn import_take_for_shot(
    root: &Path,
    shot_id: &str,
    src_video: &Path,
    approve: bool,
) -> Result<TakeImportItem, String> {
    import_take_for_shot_with_options(root, shot_id, src_video, approve, false)?
        .ok_or_else(|| format!("shot '{shot_id}' take import returned no item"))
}

fn match_shot_id_for_stem(project: &ProjectV4, stem: &str) -> Option<String> {
    if let Some(shot) = project.shot(stem) {
        return Some(shot.id.clone());
    }
    project
        .shots
        .iter()
        .find(|s| s.id.eq_ignore_ascii_case(stem))
        .map(|s| s.id.clone())
}

/// Bulk-import every `<shot_id>.mp4` clip in `film_dir` matching a shot in `vcue_project.json`,
/// optionally skipping shots whose currently selected take already matches the incoming SHA-256.
pub fn import_takes_from_dir_with_options(
    root: &Path,
    film_dir: &Path,
    approve: bool,
    changed_only: bool,
) -> Result<TakeImportSummary, String> {
    if !film_dir.is_dir() {
        return Err(format!("take import directory not found: {}", film_dir.display()));
    }

    let mut mp4_files: Vec<PathBuf> = fs::read_dir(film_dir)
        .map_err(|e| format!("read directory {}: {e}", film_dir.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("mp4"))
                    .unwrap_or(false)
        })
        .collect();
    mp4_files.sort();

    let (mut project, mut history) = load_v4_workspace(root)?;
    let pre_snapshot = project.clone();

    let mut imported = Vec::new();
    let mut unchanged_shots = Vec::new();
    let mut skipped_files = Vec::new();
    let mut warnings = Vec::new();
    let mut ffmpeg_opt: Option<PathBuf> = None;

    for path in &mp4_files {
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        let Some(shot_id) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|stem| match_shot_id_for_stem(&project, stem))
        else {
            skipped_files.push(file_name);
            continue;
        };

        if changed_only && is_take_unchanged_for_shot(&project, &shot_id, path)? {
            unchanged_shots.push(shot_id);
            continue;
        }

        let ffmpeg = match &ffmpeg_opt {
            Some(bin) => bin.clone(),
            None => {
                let bin = find_ffmpeg_bin().map_err(|e| format!("locate ffmpeg: {e}"))?;
                ffmpeg_opt = Some(bin.clone());
                bin
            }
        };

        let item = import_one_into_loaded(
            root,
            &ffmpeg,
            &mut project,
            &mut history,
            &shot_id,
            path,
            approve,
            &mut warnings,
        )?;
        imported.push(item);
    }

    if imported.is_empty() && unchanged_shots.is_empty() {
        return Err(format!(
            "no matching <shot_id>.mp4 files found in {} ({} mp4 scanned)",
            film_dir.display(),
            mp4_files.len()
        ));
    }

    let mut total_remarks_marked_fixed = 0usize;
    if !imported.is_empty() {
        history.push_undo(format!("import-take batch ({} shots)", imported.len()), pre_snapshot);
        save_v4_workspace_pair(root, &project, &history)?;

        for item in &mut imported {
            let fixed = mark_shot_remarks_fixed(root, &item.shot_id)?;
            item.remarks_marked_fixed = fixed;
            total_remarks_marked_fixed += fixed;
        }
    }

    Ok(TakeImportSummary {
        imported,
        unchanged_shots,
        skipped_files,
        warnings,
        total_remarks_marked_fixed,
    })
}

/// Bulk-import every `<shot_id>.mp4` clip in `film_dir` matching a shot in `vcue_project.json`.
pub fn import_takes_from_dir(
    root: &Path,
    film_dir: &Path,
    approve: bool,
) -> Result<TakeImportSummary, String> {
    import_takes_from_dir_with_options(root, film_dir, approve, false)
}
