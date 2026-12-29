//! V10/V11/R11 Concurrency-Safe CLI Take Importer (`vcue import-take`).
//!
//! Imports one shot MP4 or an entire directory of `<shot_id>.mp4` clips non-destructively:
//! - Runs slow I/O (ffprobe + atomic `create_new` copy + SHA-256) OUTSIDE `WorkspaceLockGuard`
//!   so open GUI/Web Studio windows never stall during imports.
//! - Acquires `WorkspaceLockGuard`, reloads the latest on-disk `vcue_project.json` +
//!   `vcue_history.json`, allocates collision-free `take_id`s against live state, appends takes,
//!   and saves atomically via `save_v4_workspace_pair_unlocked` so concurrent GUI edits, live GPU
//!   saves, and parallel `import-take` calls NEVER overwrite each other.

use crate::v4_pipeline_backends::slugify_id;
use crate::v4_workflow::{load_v4_workspace, save_v4_workspace_pair_unlocked};
use crate::v4_workspace_merge::WorkspaceLockGuard;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use vcue_model::{sha256_file, FileRef, ProjectHistoryV4, ProjectV4, Take, TakeOrigin};
use vcue_splice::{find_ffmpeg_bin, probe_video_info};

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TakeImportOptions {
    pub approve: bool,
    pub changed_only: bool,
    pub keep_selection: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeImportItem {
    pub shot_id: String,
    pub take_id: String,
    pub video_rel_path: String,
    pub frame_count: u32,
    pub planned_duration_frames: u32,
    pub approved: bool,
    pub remarks_marked_fixed: usize,
    #[serde(default, skip_serializing_if = "is_false")]
    pub keep_selection: bool,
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

struct StagedTakeFile {
    shot_id: String,
    video_ref: FileRef,
    frame_count: u32,
    approve: bool,
    keep_selection: bool,
}

/// Atomically reserve a collision-free destination `.mp4` path in `media/takes/` using OS
/// `O_CREAT | O_EXCL` (`create_new`), then copy `src_video` into it and compute its SHA-256.
/// Runs completely outside `WorkspaceLockGuard` so concurrent imports never collide on filenames.
fn stage_take_file_unlocked(
    root: &Path,
    ffmpeg: &Path,
    shot_id: &str,
    src_video: &Path,
    seq_hint: &mut u64,
    approve: bool,
    keep_selection: bool,
) -> Result<StagedTakeFile, String> {
    if !src_video.is_file() {
        return Err(format!("source video file not found: {}", src_video.display()));
    }
    let info = probe_video_info(ffmpeg, src_video)
        .map_err(|e| format!("probe video '{}': {e}", src_video.display()))?;
    let frame_count = info.frame_count.max(1);

    let takes_dir = root.join("media/takes");
    fs::create_dir_all(&takes_dir)
        .map_err(|e| format!("create takes directory {}: {e}", takes_dir.display()))?;

    let slug = slugify_id(shot_id);
    let (rel_path, dest_abs, mut dest_file) = loop {
        let seq = *seq_hint;
        *seq_hint = seq.saturating_add(1);
        let cand_rel = format!("media/takes/{slug}_imp_{seq:04}.mp4");
        let cand_abs = root.join(&cand_rel);
        match OpenOptions::new().write(true).create_new(true).open(&cand_abs) {
            Ok(f) => break (cand_rel, cand_abs, f),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!(
                    "reserve destination take {}: {e}",
                    cand_abs.display()
                ));
            }
        }
    };

    let copy_res = (|| -> io::Result<()> {
        let mut src_f = File::open(src_video)?;
        io::copy(&mut src_f, &mut dest_file)?;
        dest_file.sync_data()?;
        Ok(())
    })();
    drop(dest_file);
    if let Err(e) = copy_res {
        let _ = fs::remove_file(&dest_abs);
        return Err(format!(
            "copy take {} -> {}: {e}",
            src_video.display(),
            dest_abs.display()
        ));
    }

    let video_ref = match FileRef::from_file(&dest_abs, &rel_path) {
        Ok(r) => r,
        Err(e) => {
            let _ = fs::remove_file(&dest_abs);
            return Err(format!("hash imported take {}: {e}", dest_abs.display()));
        }
    };

    Ok(StagedTakeFile {
        shot_id: shot_id.to_string(),
        video_ref,
        frame_count,
        approve,
        keep_selection,
    })
}

fn allocate_unique_take_id(
    project: &ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_id: &str,
) -> String {
    let slug = slugify_id(shot_id);
    loop {
        let seq = history.allocate_take_seq(project);
        let cand = format!("tk_{slug}_imp_{seq:04}");
        if project.take(&cand).is_none() {
            return cand;
        }
    }
}

/// Commit staged takes inside `WorkspaceLockGuard` onto the freshly reloaded on-disk workspace,
/// ensuring zero loss of concurrent GUI edits, live GPU takes, or parallel imports.
fn commit_staged_takes_locked(
    root: &Path,
    staged: Vec<StagedTakeFile>,
    undo_label: String,
    asset_seq_floor: u64,
    warnings: &mut Vec<String>,
) -> Result<Vec<TakeImportItem>, String> {
    let _lock = WorkspaceLockGuard::acquire(root)?;
    let (mut project, mut history) = load_v4_workspace(root)?;
    history.next_asset_seq = history.next_asset_seq.max(asset_seq_floor);
    let pre_snapshot = project.clone();

    let mut items = Vec::with_capacity(staged.len());
    for st in staged {
        let shot_snapshot = project
            .shot(&st.shot_id)
            .cloned()
            .ok_or_else(|| format!("shot '{}' not found in project", st.shot_id))?;
        let take_id = allocate_unique_take_id(&project, &mut history, &shot_snapshot.id);
        let rel_path = st.video_ref.path.clone();
        let take = Take {
            id: take_id.clone(),
            shot_id: shot_snapshot.id.clone(),
            origin: TakeOrigin::Imported,
            video: st.video_ref,
            in_frame: 0,
            frame_count: st.frame_count,
            parent_take_id: None,
            repair_id: None,
            recipe: None,
            quality_tier: Some(shot_snapshot.quality_tier),
            first_frame_sha256: shot_snapshot.current_first_frame_sha256(),
        };
        project
            .append_take(take)
            .map_err(|e| format!("append imported take '{take_id}': {e}"))?;

        if st.frame_count != shot_snapshot.duration_frames {
            warnings.push(format!(
                "shot '{}': imported take '{}' has {}f vs planned {}f (planned duration preserved)",
                shot_snapshot.id, take_id, st.frame_count, shot_snapshot.duration_frames
            ));
        }

        if !st.keep_selection {
            if let Some(shot_mut) = project.shot_mut(&shot_snapshot.id) {
                shot_mut.selected_take_id = Some(take_id.clone());
                if st.approve {
                    shot_mut.approved_take_id = Some(take_id.clone());
                }
            }
        }

        items.push(TakeImportItem {
            shot_id: shot_snapshot.id,
            take_id,
            video_rel_path: rel_path,
            frame_count: st.frame_count,
            planned_duration_frames: shot_snapshot.duration_frames,
            approved: if st.keep_selection { false } else { st.approve },
            remarks_marked_fixed: 0,
            keep_selection: st.keep_selection,
        });
    }

    history.push_undo(undo_label, pre_snapshot);
    history.tag_last_undo_created_media(&project);
    save_v4_workspace_pair_unlocked(root, &project, &history)?;
    Ok(items)
}

fn is_take_unchanged_for_shot(
    project: &ProjectV4,
    shot_id: &str,
    src_video: &Path,
    keep_selection: bool,
) -> Result<bool, String> {
    if !src_video.is_file() {
        return Err(format!("source video file not found: {}", src_video.display()));
    }
    let Some(shot) = project.shot(shot_id) else {
        return Err(format!("shot '{shot_id}' not found in project"));
    };
    if keep_selection {
        let has_any_take = project.takes.iter().any(|t| t.shot_id == shot.id);
        if !has_any_take {
            return Ok(false);
        }
        let src_sha = sha256_file(src_video)
            .map_err(|e| format!("hash source video '{}': {e}", src_video.display()))?;
        return Ok(project
            .takes
            .iter()
            .any(|t| t.shot_id == shot.id && t.video.sha256 == src_sha));
    }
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

/// Import a single MP4 take for `shot_id` with full [`TakeImportOptions`].
///
/// When `cfg.keep_selection` is `true`, the new take is appended to the project without changing
/// `shot.selected_take_id` or `shot.approved_take_id` (shots with `selected_take_id == None` stay
/// unselected). Combining `cfg.approve` with `cfg.keep_selection` is rejected without touching disk.
pub fn import_take_for_shot_with_config(
    root: &Path,
    shot_id: &str,
    src_video: &Path,
    cfg: TakeImportOptions,
) -> Result<Option<TakeImportItem>, String> {
    if cfg.approve && cfg.keep_selection {
        return Err("cannot combine --approve with --keep-selection".to_string());
    }
    let (project, history) = load_v4_workspace(root)?;
    let shot_canon = project
        .shot(shot_id)
        .map(|s| s.id.clone())
        .ok_or_else(|| format!("shot '{shot_id}' not found in project"))?;
    if cfg.changed_only
        && is_take_unchanged_for_shot(&project, &shot_canon, src_video, cfg.keep_selection)?
    {
        return Ok(None);
    }

    let ffmpeg = find_ffmpeg_bin().map_err(|e| format!("locate ffmpeg: {e}"))?;
    let mut seq_hint = history.next_asset_seq.max(1);
    let staged = stage_take_file_unlocked(
        root,
        &ffmpeg,
        &shot_canon,
        src_video,
        &mut seq_hint,
        cfg.approve,
        cfg.keep_selection,
    )?;

    let mut warnings = Vec::new();
    let mut items = commit_staged_takes_locked(
        root,
        vec![staged],
        format!("import-take: {shot_canon}"),
        seq_hint,
        &mut warnings,
    )?;
    // V16: importing a new take moves prior video remarks to "Prior Version" automatically
    // without falsely stamping `fixed_watch_again = true` on unverified remarks.
    Ok(items.pop())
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
    import_take_for_shot_with_config(
        root,
        shot_id,
        src_video,
        TakeImportOptions {
            approve,
            changed_only,
            keep_selection: false,
        },
    )
}

/// Import a single MP4 take for `shot_id`, preserving `shot.duration_frames`.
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

/// Bulk-import every `<shot_id>.mp4` clip in `film_dir` matching a shot in `vcue_project.json`
/// using full [`TakeImportOptions`].
///
/// When `cfg.keep_selection` is `true`, each shot's `selected_take_id` and `approved_take_id`
/// remain untouched (shots with `selected_take_id == None` stay unselected). Combining
/// `cfg.approve` with `cfg.keep_selection` is rejected before touching disk.
pub fn import_takes_from_dir_with_config(
    root: &Path,
    film_dir: &Path,
    cfg: TakeImportOptions,
) -> Result<TakeImportSummary, String> {
    if cfg.approve && cfg.keep_selection {
        return Err("cannot combine --approve with --keep-selection".to_string());
    }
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

    let (project, history) = load_v4_workspace(root)?;
    let mut seq_hint = history.next_asset_seq.max(1);
    let mut staged = Vec::new();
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

        if cfg.changed_only
            && is_take_unchanged_for_shot(&project, &shot_id, path, cfg.keep_selection)?
        {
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

        staged.push(stage_take_file_unlocked(
            root,
            &ffmpeg,
            &shot_id,
            path,
            &mut seq_hint,
            cfg.approve,
            cfg.keep_selection,
        )?);
    }

    if staged.is_empty() && unchanged_shots.is_empty() {
        return Err(format!(
            "no matching <shot_id>.mp4 files found in {} ({} mp4 scanned)",
            film_dir.display(),
            mp4_files.len()
        ));
    }

    let imported = if !staged.is_empty() {
        let count = staged.len();
        commit_staged_takes_locked(
            root,
            staged,
            format!("import-take batch ({count} shots)"),
            seq_hint,
            &mut warnings,
        )?
    } else {
        Vec::new()
    };

    Ok(TakeImportSummary {
        imported,
        unchanged_shots,
        skipped_files,
        warnings,
        total_remarks_marked_fixed: 0,
    })
}

/// Bulk-import every `<shot_id>.mp4` clip in `film_dir` matching a shot in `vcue_project.json`,
/// optionally skipping shots whose currently selected take already matches the incoming SHA-256.
pub fn import_takes_from_dir_with_options(
    root: &Path,
    film_dir: &Path,
    approve: bool,
    changed_only: bool,
) -> Result<TakeImportSummary, String> {
    import_takes_from_dir_with_config(
        root,
        film_dir,
        TakeImportOptions {
            approve,
            changed_only,
            keep_selection: false,
        },
    )
}

/// Bulk-import every `<shot_id>.mp4` clip in `film_dir` matching a shot in `vcue_project.json`.
pub fn import_takes_from_dir(
    root: &Path,
    film_dir: &Path,
    approve: bool,
) -> Result<TakeImportSummary, String> {
    import_takes_from_dir_with_options(root, film_dir, approve, false)
}
