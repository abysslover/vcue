//! Cross-process OS `flock` + in-process per-workspace mutex lock (`work/.vcue_workspace.lock`)
//! and full 3-way disk-aware merge save for `ProjectV4`.
//!
//! Serializes all `vcue_project.json` + `vcue_history.json` mutations across GUI, Web Studio,
//! CLI, and live GPU writers with a 5-second lock timeout (preventing indefinite hangs),
//! automatic mutex poison recovery, and kernel-guaranteed lock release on process crash.

use crate::v4_live_gpu_lock::{canonical_ws_key, open_lock_file, OsFileLock};
use crate::v4_workflow::{load_v4_workspace, save_v4_workspace_pair_unlocked_with_fsync};
use crate::v4_workspace_merge_ops::{merge_external_disk_history, merge_external_disk_project};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, TryLockError};
use std::thread;
use std::time::{Duration, Instant};
use vcue_model::{
    sha256_file, ProjectHistoryV4, ProjectV4, HISTORY_V4_FILENAME, PROJECT_V4_FILENAME,
    SCHEMA_HISTORY_V4,
};

const WORKSPACE_LOCK_REL: &str = "work/.vcue_workspace.lock";
pub(crate) const WORKSPACE_LOCK_TIMEOUT: Duration = Duration::from_secs(5);

fn workspace_mutex_map() -> &'static Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>> {
    static MAP: OnceLock<Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Unified per-workspace mutation lock (`work/.vcue_workspace.lock`) combining an in-process
/// per-workspace `Mutex` (with poison recovery) and an OS `flock(LOCK_EX | LOCK_NB)` polling
/// loop bounded by `WORKSPACE_LOCK_TIMEOUT` (5 seconds).
///
/// Callers holding `WorkspaceLockGuard` MUST call `save_v4_workspace_pair_unlocked` inside
/// the critical section and MUST NOT call `save_v4_workspace_pair` or
/// `save_v4_workspace_pair_merging_disk` (which acquire this same lock).
pub(crate) struct WorkspaceLockGuard {
    _in_proc_guard: MutexGuard<'static, ()>,
    _os_lock: OsFileLock,
}

impl WorkspaceLockGuard {
    pub(crate) fn acquire(root: &Path) -> Result<Self, String> {
        Self::acquire_with_timeout(root, WORKSPACE_LOCK_TIMEOUT)
    }

    pub(crate) fn acquire_with_timeout(root: &Path, timeout: Duration) -> Result<Self, String> {
        let deadline = Instant::now() + timeout;
        let key = canonical_ws_key(root);
        let mtx: Arc<Mutex<()>> = {
            let mut map = workspace_mutex_map()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            Arc::clone(map.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))))
        };
        // Safety: Arc is kept alive permanently in the global OnceLock BTreeMap.
        let leaked_ref: &'static Mutex<()> = unsafe { &*(Arc::as_ptr(&mtx)) };
        let mut backoff = Duration::from_millis(5);
        let in_proc_guard = loop {
            match leaked_ref.try_lock() {
                Ok(g) => break g,
                Err(TryLockError::Poisoned(p)) => break p.into_inner(),
                Err(TryLockError::WouldBlock) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return Err(format!(
                            "timed out waiting for workspace lock {}",
                            root.join(WORKSPACE_LOCK_REL).display()
                        ));
                    }
                    let rem = deadline.saturating_duration_since(now);
                    thread::sleep(backoff.min(rem));
                    backoff = (backoff * 2).min(Duration::from_millis(50));
                }
            }
        };
        let lock_path = root.join(WORKSPACE_LOCK_REL);
        let file = open_lock_file(&lock_path)?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        let os_lock = OsFileLock::acquire_with_timeout(file, remaining)
            .map_err(|e| format!("acquire workspace lock {}: {e}", lock_path.display()))?;
        Ok(Self {
            _in_proc_guard: in_proc_guard,
            _os_lock: os_lock,
        })
    }
}

/// Compute the SHA-256 hex digest of `vcue_project.json` in `root`, or `None` if absent/unreadable.
pub fn workspace_project_sha256(root: &Path) -> Option<String> {
    let path = root.join(PROJECT_V4_FILENAME);
    path.is_file().then(|| sha256_file(&path).ok()).flatten()
}

/// Load `(project, history, base_project, base_sha)` together for safe lock-free CLI work
/// followed by [`save_v4_workspace_pair_merging_disk`].
pub(crate) fn load_v4_workspace_for_merge(
    root: &Path,
) -> Result<(ProjectV4, ProjectHistoryV4, ProjectV4, Option<String>), String> {
    let base_sha = workspace_project_sha256(root);
    let (project, history) = load_v4_workspace(root)?;
    let base_project = project.clone();
    Ok((project, history, base_project, base_sha))
}

/// Atomically persist `project` and `history` under `work/.vcue_workspace.lock`, performing a
/// full 3-way merge from on-disk `vcue_project.json` whenever an external writer modified the
/// file since `expected_disk_sha` was recorded.
///
/// Returns the SHA-256 hex digest of the newly persisted `vcue_project.json`.
pub fn save_v4_workspace_pair_merging_disk(
    root: &Path,
    base_project: Option<&ProjectV4>,
    expected_disk_sha: Option<&str>,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
) -> Result<String, String> {
    save_v4_workspace_pair_merging_disk_with_timeout(
        root,
        base_project,
        expected_disk_sha,
        project,
        history,
        WORKSPACE_LOCK_TIMEOUT,
    )
}

/// Same 3-way disk-aware merge save as [`save_v4_workspace_pair_merging_disk`], but with an
/// explicit lock acquisition timeout so interactive UI threads never stall for 5 seconds when
/// another process holds `work/.vcue_workspace.lock`.
pub fn save_v4_workspace_pair_merging_disk_with_timeout(
    root: &Path,
    base_project: Option<&ProjectV4>,
    expected_disk_sha: Option<&str>,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    lock_timeout: Duration,
) -> Result<String, String> {
    save_v4_workspace_pair_merging_disk_with_report(
        root,
        base_project,
        expected_disk_sha,
        project,
        history,
        lock_timeout,
    )
    .map(|(sha, _)| sha)
}

/// Same 3-way disk-aware merge save, additionally returning the external on-disk `ProjectV4`
/// whenever the file diverged from `expected_disk_sha` and was merged into `project`.
pub fn save_v4_workspace_pair_merging_disk_with_report(
    root: &Path,
    base_project: Option<&ProjectV4>,
    expected_disk_sha: Option<&str>,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    lock_timeout: Duration,
) -> Result<(String, Option<ProjectV4>), String> {
    save_v4_workspace_pair_merging_disk_impl(
        root,
        base_project,
        expected_disk_sha,
        project,
        history,
        lock_timeout,
        true,
    )
    .map(|(sha, merged, _)| (sha, merged))
}

/// Interactive GUI variant of [`save_v4_workspace_pair_merging_disk_with_report`] that atomically
/// writes and renames `vcue_project.json`, `vcue_history.json`, and any new history snapshots
/// without blocking the calling thread on `fsync()`, returning the paths that should be synced
/// by the background durability worker.
pub fn save_v4_workspace_pair_merging_disk_no_fsync(
    root: &Path,
    base_project: Option<&ProjectV4>,
    expected_disk_sha: Option<&str>,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    lock_timeout: Duration,
) -> Result<(String, Option<ProjectV4>, Vec<PathBuf>), String> {
    save_v4_workspace_pair_merging_disk_impl(
        root,
        base_project,
        expected_disk_sha,
        project,
        history,
        lock_timeout,
        false,
    )
}

fn save_v4_workspace_pair_merging_disk_impl(
    root: &Path,
    base_project: Option<&ProjectV4>,
    expected_disk_sha: Option<&str>,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    lock_timeout: Duration,
    fsync_inline: bool,
) -> Result<(String, Option<ProjectV4>, Vec<PathBuf>), String> {
    if history.schema != SCHEMA_HISTORY_V4 {
        return Err(format!(
            "refusing to save invalid history schema '{}', expected '{}'",
            history.schema, SCHEMA_HISTORY_V4
        ));
    }
    fs::create_dir_all(root)
        .map_err(|e| format!("create workspace dir {}: {e}", root.display()))?;

    let _lock = WorkspaceLockGuard::acquire_with_timeout(root, lock_timeout)?;

    let project_path = root.join(PROJECT_V4_FILENAME);
    let history_path = root.join(HISTORY_V4_FILENAME);
    let current_disk_sha = workspace_project_sha256(root);
    let mut merged_disk_proj = None;

    if let Some(exp) = expected_disk_sha {
        if current_disk_sha.as_deref() != Some(exp) && project_path.is_file() {
            let disk_proj = ProjectV4::load(&project_path).map_err(|e| {
                format!(
                    "refusing to overwrite modified {} that could not be loaded: {e}",
                    PROJECT_V4_FILENAME
                )
            })?;
            disk_proj.validate().map_err(|e| {
                format!(
                    "refusing to overwrite modified {} that failed validation: {e}",
                    PROJECT_V4_FILENAME
                )
            })?;
            if let Ok(disk_hist) = ProjectHistoryV4::load(&history_path) {
                merge_external_disk_history(&disk_hist, history);
            }
            merge_external_disk_project(base_project, &disk_proj, project, history);
            merged_disk_proj = Some(disk_proj);
        }
    }

    let sync_paths =
        save_v4_workspace_pair_unlocked_with_fsync(root, project, history, fsync_inline)?;

    let new_sha = workspace_project_sha256(root)
        .ok_or_else(|| format!("saved {} but failed to compute SHA-256", project_path.display()))?;
    Ok((new_sha, merged_disk_proj, sync_paths))
}

/// Returns `true` if `label` identifies a legacy automated batch/GPU registration undo entry
/// that must be skipped during user Undo/Redo so background queue runs never undo generated takes.
pub fn is_automated_registration_undo_label(label: &str) -> bool {
    let trimmed = label.trim();
    trimmed.starts_with("배치 GPU 생성")
        || trimmed.starts_with("Batch GPU")
        || trimmed.starts_with("실시간 GPU 생성")
        || trimmed.starts_with("구간 이어붙이기 등록")
}

/// Preserve all existing takes, repairs, first-frame candidates, and newly-registered shot
/// take/keyframe selections when restoring a snapshot via Undo or Redo so history navigation
/// never deletes externally registered (e.g. queue) media, while still reverting any specific
/// take/repair/first-frame IDs explicitly created by the undone user action.
pub fn preserve_media_on_history_restore(current: &ProjectV4, restored: &mut ProjectV4) {
    let empty: BTreeSet<String> = BTreeSet::new();
    preserve_media_on_history_restore_excluding(current, restored, &empty, &empty, &empty);
}

fn preserve_media_on_history_restore_excluding(
    current: &ProjectV4,
    restored: &mut ProjectV4,
    excluded_takes: &BTreeSet<String>,
    excluded_repairs: &BTreeSet<String>,
    excluded_first_frames: &BTreeSet<String>,
) {
    let restored_orig_take_ids: BTreeSet<String> =
        restored.takes.iter().map(|t| t.id.clone()).collect();
    let valid_shots: BTreeSet<String> = restored.shots.iter().map(|s| s.id.clone()).collect();

    let mut reinserted_takes: BTreeSet<String> = BTreeSet::new();
    for cur_take in &current.takes {
        if !excluded_takes.contains(&cur_take.id)
            && !restored_orig_take_ids.contains(&cur_take.id)
            && valid_shots.contains(&cur_take.shot_id)
            && restored.take(&cur_take.id).is_none()
        {
            restored.takes.push(cur_take.clone());
            reinserted_takes.insert(cur_take.id.clone());
        }
    }

    let take_ids: BTreeSet<String> = restored.takes.iter().map(|t| t.id.clone()).collect();
    for cur_rep in &current.repairs {
        if excluded_repairs.contains(&cur_rep.id) {
            continue;
        }
        if let Some(rep_mut) = restored.repair_mut(&cur_rep.id) {
            for cid in &cur_rep.candidate_take_ids {
                if !excluded_takes.contains(cid)
                    && take_ids.contains(cid)
                    && !rep_mut.candidate_take_ids.iter().any(|x| x == cid)
                {
                    rep_mut.candidate_take_ids.push(cid.clone());
                }
            }
            continue;
        }
        let filtered_cands: Vec<String> = cur_rep
            .candidate_take_ids
            .iter()
            .filter(|cid| !excluded_takes.contains(*cid))
            .cloned()
            .collect();
        let chosen = cur_rep
            .chosen_take_id
            .as_ref()
            .filter(|cid| !excluded_takes.contains(*cid))
            .cloned();
        let refs_ok = take_ids.contains(&cur_rep.base_take_id)
            && filtered_cands.iter().all(|cid| take_ids.contains(cid))
            && chosen.as_deref().is_none_or(|cid| take_ids.contains(cid));
        if refs_ok {
            let mut rep_copy = cur_rep.clone();
            rep_copy.candidate_take_ids = filtered_cands;
            rep_copy.chosen_take_id = chosen;
            restored.repairs.push(rep_copy);
        }
    }

    if !reinserted_takes.is_empty() {
        loop {
            let valid_takes: BTreeSet<String> =
                restored.takes.iter().map(|t| t.id.clone()).collect();
            let valid_repairs: BTreeSet<String> =
                restored.repairs.iter().map(|r| r.id.clone()).collect();
            let before = restored.takes.len();
            restored.takes.retain(|t| {
                !reinserted_takes.contains(&t.id)
                    || (t
                        .parent_take_id
                        .as_deref()
                        .is_none_or(|p| valid_takes.contains(p))
                        && t
                            .repair_id
                            .as_deref()
                            .is_none_or(|r| valid_repairs.contains(r)))
            });
            if restored.takes.len() == before {
                break;
            }
        }
    }

    let take_shots: Vec<(String, String)> = restored
        .takes
        .iter()
        .map(|t| (t.id.clone(), t.shot_id.clone()))
        .collect();
    let take_belongs = |tid: &str, sid: &str| {
        take_shots.iter().any(|(id, s)| id == tid && s == sid)
    };
    for shot in &mut restored.shots {
        let Some(cur_shot) = current.shot(&shot.id) else {
            continue;
        };
        let orig_kf_ids: BTreeSet<String> =
            shot.first_frames.iter().map(|k| k.id.clone()).collect();
        for cur_kf in &cur_shot.first_frames {
            if !excluded_first_frames.contains(&cur_kf.id) && !orig_kf_ids.contains(&cur_kf.id) {
                shot.first_frames.push(cur_kf.clone());
            }
        }
        if let Some(cur_sel) = cur_shot.selected_take_id.as_deref() {
            if !excluded_takes.contains(cur_sel)
                && !restored_orig_take_ids.contains(cur_sel)
                && take_belongs(cur_sel, &shot.id)
            {
                shot.selected_take_id = Some(cur_sel.to_string());
            }
        }
        if let Some(cur_app) = cur_shot.approved_take_id.as_deref() {
            if !excluded_takes.contains(cur_app)
                && !restored_orig_take_ids.contains(cur_app)
                && take_belongs(cur_app, &shot.id)
            {
                shot.approved_take_id = Some(cur_app.to_string());
            }
        }
        if let Some(cur_sel_kf) = cur_shot.selected_first_frame_id.as_deref() {
            if !excluded_first_frames.contains(cur_sel_kf)
                && !orig_kf_ids.contains(cur_sel_kf)
                && shot.first_frame(cur_sel_kf).is_some()
            {
                shot.selected_first_frame_id = Some(cur_sel_kf.to_string());
            }
        }
        if let Some(cur_app_kf) = cur_shot.approved_first_frame_id.as_deref() {
            if !excluded_first_frames.contains(cur_app_kf)
                && !orig_kf_ids.contains(cur_app_kf)
                && shot.first_frame(cur_app_kf).is_some()
            {
                shot.approved_first_frame_id = Some(cur_app_kf.to_string());
            }
        }
    }
}

/// Pop the latest non-automated undo snapshot from `history`, skipping legacy automated
/// batch/GPU registration entries, reverting any media IDs created by this specific user
/// action while preserving all other takes/repairs/first-frames (e.g. background queue takes).
pub fn apply_undo_preserving_media(
    current: &ProjectV4,
    history: &mut ProjectHistoryV4,
) -> Option<(String, u64, ProjectV4)> {
    while history
        .undo_stack
        .last()
        .is_some_and(|e| is_automated_registration_undo_label(&e.label))
    {
        history.undo_stack.pop();
    }
    let mut pop = history.undo_with_meta(current.clone())?;
    let mut ex_takes: BTreeSet<String> = pop.created_take_ids.into_iter().collect();
    let mut ex_repairs: BTreeSet<String> = pop.created_repair_ids.into_iter().collect();
    let mut ex_kfs: BTreeSet<String> = pop.created_first_frame_ids.into_iter().collect();
    // Legacy history fallback: if the entry predates explicit `created_*_ids`, identify any
    // newly-added take/repair/first-frame whose exact ID appears in the undo label.
    if ex_takes.is_empty() && ex_repairs.is_empty() && ex_kfs.is_empty() {
        for t in &current.takes {
            if pop.restored.take(&t.id).is_none() && pop.label.contains(&t.id) {
                ex_takes.insert(t.id.clone());
            }
        }
        for r in &current.repairs {
            if pop.restored.repair(&r.id).is_none() && pop.label.contains(&r.id) {
                ex_repairs.insert(r.id.clone());
            }
        }
        for s in &current.shots {
            let rs = pop.restored.shot(&s.id);
            for kf in &s.first_frames {
                if !rs.is_some_and(|x| x.first_frame(&kf.id).is_some())
                    && pop.label.contains(&kf.id)
                {
                    ex_kfs.insert(kf.id.clone());
                }
            }
        }
    }
    preserve_media_on_history_restore_excluding(
        current,
        &mut pop.restored,
        &ex_takes,
        &ex_repairs,
        &ex_kfs,
    );
    Some((pop.label, pop.epoch, pop.restored))
}

/// Pop the latest non-automated redo snapshot from `history` and preserve all
/// takes/repairs/first-frames currently present in `current`.
pub fn apply_redo_preserving_media(
    current: &ProjectV4,
    history: &mut ProjectHistoryV4,
) -> Option<(String, u64, ProjectV4)> {
    while history
        .redo_stack
        .last()
        .is_some_and(|e| is_automated_registration_undo_label(&e.label))
    {
        history.redo_stack.pop();
    }
    let mut pop = history.redo_with_meta(current.clone())?;
    preserve_media_on_history_restore(current, &mut pop.restored);
    Some((pop.label, pop.epoch, pop.restored))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static LOCK_TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_lock_dir(tag: &str) -> PathBuf {
        let n = LOCK_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "vcue_lock_unit_{tag}_{}_{}",
            std::process::id(),
            n
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    #[test]
    fn workspace_lock_times_out_when_os_flock_is_held() {
        let dir = temp_lock_dir("os_timeout");
        let lock_path = dir.join(WORKSPACE_LOCK_REL);
        let holder_file = open_lock_file(&lock_path).expect("open holder");
        let _holder = OsFileLock::try_acquire_nonblocking(holder_file)
            .expect("flock call")
            .expect("holder acquired");

        let start = Instant::now();
        let err = WorkspaceLockGuard::acquire_with_timeout(&dir, Duration::from_millis(120))
            .err()
            .expect("must time out while OS lock is held");
        assert!(
            err.to_ascii_lowercase().contains("timed out"),
            "expected timeout error, got: {err}"
        );
        assert!(start.elapsed() >= Duration::from_millis(100));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn workspace_lock_recovers_from_poisoned_in_process_mutex() {
        let dir = temp_lock_dir("poison");
        let dir_clone = dir.clone();
        let handle = thread::spawn(move || {
            let _guard =
                WorkspaceLockGuard::acquire(&dir_clone).expect("acquire in panicking thread");
            panic!("intentional panic while holding WorkspaceLockGuard");
        });
        assert!(handle.join().is_err());

        // Subsequent acquisition MUST recover cleanly from the poisoned mutex (no permanent wedge)
        let guard = WorkspaceLockGuard::acquire_with_timeout(&dir, Duration::from_secs(1))
            .expect("must recover from poisoned mutex");
        drop(guard);
        let _ = fs::remove_dir_all(&dir);
    }
}
