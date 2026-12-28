//! Cross-process workspace mutation lockfile and 3-way disk-aware merge save for `ProjectV4`.
//!
//! Prevents an open GUI or Web Studio window with a stale in-memory `ProjectV4` snapshot from
//! silently overwriting externally added takes, shot selections/approvals, first frames, line
//! audio, BGM candidates, or repairs when saving a user edit.

use crate::v4_workflow::save_v4_workspace_pair_unlocked;
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use vcue_model::{
    sha256_file, ProjectHistoryV4, ProjectV4, Shot, HISTORY_V4_FILENAME, PROJECT_V4_FILENAME,
    SCHEMA_HISTORY_V4,
};

const WORKSPACE_LOCK_REL: &str = "work/.vcue_workspace.lock";
const LOCK_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
const LOCK_STALE_AGE: Duration = Duration::from_secs(30);

/// Cross-process RAII exclusive lockfile (`work/.vcue_workspace.lock`) acquired around
/// `vcue_project.json` + `vcue_history.json` pair writes.
pub(crate) struct WorkspaceLockGuard {
    path: PathBuf,
}

impl WorkspaceLockGuard {
    pub(crate) fn acquire(root: &Path) -> Result<Self, String> {
        let lock_path = root.join(WORKSPACE_LOCK_REL);
        if let Some(parent) = lock_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create lock dir {}: {e}", parent.display()))?;
        }
        let deadline = Instant::now() + LOCK_WAIT_TIMEOUT;
        let mut backoff = Duration::from_millis(5);
        loop {
            match OpenOptions::new().write(true).create_new(true).open(&lock_path) {
                Ok(mut f) => {
                    let ts_ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
                    let _ = writeln!(f, "pid={} ts_ms={ts_ms}", std::process::id());
                    return Ok(Self { path: lock_path });
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                    if is_lock_stale(&lock_path) { let _ = fs::remove_file(&lock_path); continue; }
                    if Instant::now() >= deadline {
                        return Err(format!("timed out waiting for workspace lock {}", lock_path.display()));
                    }
                    thread::sleep(backoff);
                    backoff = (backoff * 2).min(Duration::from_millis(50));
                }
                Err(e) => return Err(format!("acquire workspace lock {}: {e}", lock_path.display())),
            }
        }
    }
}

impl Drop for WorkspaceLockGuard {
    fn drop(&mut self) { let _ = fs::remove_file(&self.path); }
}

fn is_lock_stale(path: &Path) -> bool {
    let Ok(modified) = fs::metadata(path).and_then(|m| m.modified()) else { return false; };
    SystemTime::now().duration_since(modified).map(|age| age > LOCK_STALE_AGE).unwrap_or(false)
}

/// Compute the SHA-256 hex digest of `vcue_project.json` in `root`, or `None` if absent/unreadable.
pub fn workspace_project_sha256(root: &Path) -> Option<String> {
    let path = root.join(PROJECT_V4_FILENAME);
    path.is_file().then(|| sha256_file(&path).ok()).flatten()
}

/// Atomically persist `project` and `history` under `work/.vcue_workspace.lock`, performing a
/// 3-way merge from on-disk `vcue_project.json` whenever an external writer modified the file
/// since `expected_disk_sha` was recorded.
///
/// Returns the SHA-256 hex digest of the newly persisted `vcue_project.json`.
pub fn save_v4_workspace_pair_merging_disk(
    root: &Path,
    base_project: Option<&ProjectV4>,
    expected_disk_sha: Option<&str>,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
) -> Result<String, String> {
    if history.schema != SCHEMA_HISTORY_V4 {
        return Err(format!(
            "refusing to save invalid history schema '{}', expected '{}'",
            history.schema, SCHEMA_HISTORY_V4
        ));
    }
    fs::create_dir_all(root).map_err(|e| format!("create workspace dir {}: {e}", root.display()))?;

    let _lock = WorkspaceLockGuard::acquire(root)?;

    let project_path = root.join(PROJECT_V4_FILENAME);
    let history_path = root.join(HISTORY_V4_FILENAME);
    let current_disk_sha = workspace_project_sha256(root);

    if let Some(exp) = expected_disk_sha {
        if current_disk_sha.as_deref() != Some(exp) && project_path.is_file() {
            if let Ok(disk_proj) = ProjectV4::load(&project_path) {
                if disk_proj.validate().is_ok() {
                    merge_external_disk_project(base_project, &disk_proj, project);
                }
            }
            if let Ok(disk_hist) = ProjectHistoryV4::load(&history_path) {
                merge_external_disk_history(&disk_hist, history);
            }
        }
    }

    save_v4_workspace_pair_unlocked(root, project, history)?;

    workspace_project_sha256(root)
        .ok_or_else(|| format!("saved {} but failed to compute SHA-256", project_path.display()))
}

fn merge_external_disk_history(disk_hist: &ProjectHistoryV4, history: &mut ProjectHistoryV4) {
    history.next_take_seq = history.next_take_seq.max(disk_hist.next_take_seq);
    history.next_repair_seq = history.next_repair_seq.max(disk_hist.next_repair_seq);
    history.next_asset_seq = history.next_asset_seq.max(disk_hist.next_asset_seq);
    for (k, v) in &disk_hist.seam_reviews {
        history.seam_reviews.entry(k.clone()).or_insert_with(|| v.clone());
    }
}

fn merge_external_disk_project(
    base_project: Option<&ProjectV4>,
    disk_proj: &ProjectV4,
    project: &mut ProjectV4,
) {
    // 1. Preserve externally added takes not present in `base_project` and not in `project`.
    let mut newly_added_takes: BTreeSet<String> = BTreeSet::new();
    for disk_take in &disk_proj.takes {
        if project.take(&disk_take.id).is_some()
            || base_project.is_some_and(|b| b.take(&disk_take.id).is_some())
            || project.shot(&disk_take.shot_id).is_none()
        {
            continue;
        }
        if project.append_take(disk_take.clone()).is_ok() {
            newly_added_takes.insert(disk_take.id.clone());
        }
    }

    // 2. Preserve externally added repairs (and newly appended candidate_take_ids on repairs).
    for disk_rep in &disk_proj.repairs {
        if let Some(local_rep) = project.repair(&disk_rep.id) {
            let base_rep = base_project.and_then(|b| b.repair(&disk_rep.id));
            let existing: BTreeSet<&str> =
                local_rep.candidate_take_ids.iter().map(String::as_str).collect();
            let to_add: Vec<String> = disk_rep
                .candidate_take_ids
                .iter()
                .filter(|cid| {
                    !existing.contains(cid.as_str())
                        && !base_rep.is_some_and(|b| b.candidate_take_ids.iter().any(|x| x == *cid))
                        && project.take(cid).is_some()
                })
                .cloned()
                .collect();
            if let Some(rep_mut) = project.repair_mut(&disk_rep.id) {
                rep_mut.candidate_take_ids.extend(to_add);
            }
            continue;
        }
        if base_project.is_some_and(|b| b.repair(&disk_rep.id).is_some()) {
            continue;
        }
        let refs_ok = project.take(&disk_rep.base_take_id).is_some()
            && disk_rep.candidate_take_ids.iter().all(|cid| project.take(cid).is_some())
            && disk_rep.chosen_take_id.as_deref().is_none_or(|cid| project.take(cid).is_some());
        if refs_ok {
            project.repairs.push(disk_rep.clone());
        }
    }

    // Prune any newly appended take whose parent_take_id or repair_id is unsatisfied.
    if !newly_added_takes.is_empty() {
        let valid_takes: BTreeSet<String> = project.takes.iter().map(|t| t.id.clone()).collect();
        let valid_repairs: BTreeSet<String> = project.repairs.iter().map(|r| r.id.clone()).collect();
        project.takes.retain(|t| {
            !newly_added_takes.contains(&t.id)
                || (t.parent_take_id.as_deref().is_none_or(|p| valid_takes.contains(p))
                    && t.repair_id.as_deref().is_none_or(|r| valid_repairs.contains(r)))
        });
    }

    // 3. 3-way merge shot selections/approvals and first_frames.
    let take_shots: Vec<(String, String)> =
        project.takes.iter().map(|t| (t.id.clone(), t.shot_id.clone())).collect();
    let take_for_shot = |tid: &str, sid: &str| take_shots.iter().any(|(id, s)| id == tid && s == sid);
    for shot in &mut project.shots {
        let Some(disk_s) = disk_proj.shot(&shot.id) else { continue; };
        let base_s = base_project.and_then(|b| b.shot(&shot.id));
        for disk_kf in &disk_s.first_frames {
            if shot.first_frame(&disk_kf.id).is_none()
                && !base_s.is_some_and(|b| b.first_frame(&disk_kf.id).is_some())
            {
                shot.first_frames.push(disk_kf.clone());
            }
        }
        merge_opt_id(&mut shot.selected_take_id, base_s.map(|b| &b.selected_take_id), &disk_s.selected_take_id, |tid| take_for_shot(tid, &shot.id));
        merge_opt_id(&mut shot.approved_take_id, base_s.map(|b| &b.approved_take_id), &disk_s.approved_take_id, |tid| take_for_shot(tid, &shot.id));
        merge_shot_first_frame_ids(shot, base_s, disk_s);
    }

    // 4. 3-way merge dialogue line audio + audio_text_sha256.
    for line in &mut project.lines {
        let Some(disk_l) = disk_proj.line(&line.id) else { continue; };
        let base_l = base_project.and_then(|b| b.line(&line.id));
        let adopt = match base_l {
            Some(b) => disk_l.audio != b.audio && line.audio == b.audio,
            None => line.audio.is_none() && disk_l.audio.is_some(),
        };
        if adopt {
            line.audio = disk_l.audio.clone();
            line.audio_text_sha256 = disk_l.audio_text_sha256.clone();
        }
    }

    // 5. Preserve externally added BGM candidates and 3-way merge selected_bgm_candidate_id.
    for disk_bgm in &disk_proj.chapter.bgm_candidates {
        if project.chapter.bgm_candidate(&disk_bgm.id).is_none()
            && !base_project.is_some_and(|b| b.chapter.bgm_candidate(&disk_bgm.id).is_some())
        {
            project.chapter.bgm_candidates.push(disk_bgm.clone());
        }
    }
    let bgm_ids: BTreeSet<String> = project.chapter.bgm_candidates.iter().map(|c| c.id.clone()).collect();
    merge_opt_id(&mut project.chapter.selected_bgm_candidate_id, base_project.map(|b| &b.chapter.selected_bgm_candidate_id), &disk_proj.chapter.selected_bgm_candidate_id, |cid| bgm_ids.contains(cid));
}

fn merge_opt_id<F: Fn(&str) -> bool>(
    local: &mut Option<String>,
    base: Option<&Option<String>>,
    disk: &Option<String>,
    valid: F,
) {
    let adopt = match base {
        Some(b) => disk != b && local == b,
        None => local.is_none() && disk.is_some(),
    };
    if adopt && disk.as_deref().is_none_or(&valid) {
        *local = disk.clone();
    }
}

fn merge_shot_first_frame_ids(shot: &mut Shot, base_s: Option<&Shot>, disk_s: &Shot) {
    let kf_ids: BTreeSet<String> = shot.first_frames.iter().map(|k| k.id.clone()).collect();
    merge_opt_id(&mut shot.selected_first_frame_id, base_s.map(|b| &b.selected_first_frame_id), &disk_s.selected_first_frame_id, |kid| kf_ids.contains(kid));
    merge_opt_id(&mut shot.approved_first_frame_id, base_s.map(|b| &b.approved_first_frame_id), &disk_s.approved_first_frame_id, |kid| kf_ids.contains(kid));
}
