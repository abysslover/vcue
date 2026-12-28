//! Cross-process OS `flock` + in-process per-workspace mutex lock (`work/.vcue_workspace.lock`)
//! and full 3-way disk-aware merge save for `ProjectV4`.
//!
//! Serializes all `vcue_project.json` + `vcue_history.json` mutations across GUI, Web Studio,
//! CLI, and live GPU writers with a 5-second lock timeout (preventing indefinite hangs),
//! automatic mutex poison recovery, and kernel-guaranteed lock release on process crash.

use crate::v4_live_gpu_lock::{canonical_ws_key, open_lock_file, OsFileLock};
use crate::v4_workflow::{load_v4_workspace, save_v4_workspace_pair_unlocked};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, TryLockError};
use std::thread;
use std::time::{Duration, Instant};
use vcue_model::{
    sha256_file, ProjectHistoryV4, ProjectV4, Shot, HISTORY_V4_FILENAME, PROJECT_V4_FILENAME,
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
            if let Ok(disk_hist) = ProjectHistoryV4::load(&history_path) {
                merge_external_disk_history(&disk_hist, history);
            }
            if let Ok(disk_proj) = ProjectV4::load(&project_path) {
                if disk_proj.validate().is_ok() {
                    merge_external_disk_project(base_project, &disk_proj, project, history);
                }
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

fn rename_local_take_id(
    project: &mut ProjectV4,
    old_id: &str,
    new_id: &str,
) {
    for t in &mut project.takes {
        if t.id == old_id {
            t.id = new_id.to_string();
        }
        if t.parent_take_id.as_deref() == Some(old_id) {
            t.parent_take_id = Some(new_id.to_string());
        }
    }
    for s in &mut project.shots {
        if s.selected_take_id.as_deref() == Some(old_id) {
            s.selected_take_id = Some(new_id.to_string());
        }
        if s.approved_take_id.as_deref() == Some(old_id) {
            s.approved_take_id = Some(new_id.to_string());
        }
    }
    for r in &mut project.repairs {
        if r.base_take_id == old_id {
            r.base_take_id = new_id.to_string();
        }
        for cid in &mut r.candidate_take_ids {
            if cid == old_id {
                *cid = new_id.to_string();
            }
        }
        if r.chosen_take_id.as_deref() == Some(old_id) {
            r.chosen_take_id = Some(new_id.to_string());
        }
    }
}

fn merge_field<T: PartialEq + Clone>(local: &mut T, base: Option<&T>, disk: &T) {
    if let Some(b) = base {
        if disk != b && local == b {
            *local = disk.clone();
        }
    }
}

fn merge_external_disk_project(
    base_project: Option<&ProjectV4>,
    disk_proj: &ProjectV4,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
) {
    // 0. 3-way merge chapter-level fields & sets & sheets when locally unchanged.
    merge_field(&mut project.chapter.title, base_project.map(|b| &b.chapter.title), &disk_proj.chapter.title);
    merge_field(&mut project.chapter.bgm_regions, base_project.map(|b| &b.chapter.bgm_regions), &disk_proj.chapter.bgm_regions);
    merge_field(&mut project.chapter.bgm_mix, base_project.map(|b| &b.chapter.bgm_mix), &disk_proj.chapter.bgm_mix);
    merge_field(&mut project.chapter.bgm_dips, base_project.map(|b| &b.chapter.bgm_dips), &disk_proj.chapter.bgm_dips);
    merge_field(&mut project.chapter.script, base_project.map(|b| &b.chapter.script), &disk_proj.chapter.script);

    for disk_sh in &disk_proj.sheets {
        if let Some(local_sh) = project.sheets.iter_mut().find(|s| s.id == disk_sh.id) {
            let base_sh = base_project.and_then(|b| b.sheet(&disk_sh.id));
            merge_field(local_sh, base_sh, disk_sh);
        } else if !base_project.is_some_and(|b| b.sheet(&disk_sh.id).is_some()) {
            project.sheets.push(disk_sh.clone());
        }
    }
    for disk_set in &disk_proj.sets {
        if let Some(local_set) = project.sets.iter_mut().find(|s| s.id == disk_set.id) {
            let base_set = base_project.and_then(|b| b.sets.iter().find(|x| x.id == disk_set.id));
            merge_field(local_set, base_set, disk_set);
        } else if !base_project.is_some_and(|b| b.sets.iter().any(|x| x.id == disk_set.id)) {
            project.sets.push(disk_set.clone());
        }
    }

    // 1. Preserve externally added takes; if both disk and local independently minted the same
    //    new take_id for different takes, re-home the local take to a fresh unique ID first!
    let mut newly_added_takes: BTreeSet<String> = BTreeSet::new();
    for disk_take in &disk_proj.takes {
        if base_project.is_some_and(|b| b.take(&disk_take.id).is_some())
            || project.shot(&disk_take.shot_id).is_none()
        {
            continue;
        }
        if let Some(local_existing) = project.take(&disk_take.id).cloned() {
            if local_existing == *disk_take {
                continue;
            }
            let fresh_id = loop {
                let seq = history.allocate_take_seq(project);
                let cand = format!("{}_m{seq:04}", local_existing.id);
                if project.take(&cand).is_none() && disk_proj.take(&cand).is_none() {
                    break cand;
                }
            };
            rename_local_take_id(project, &local_existing.id, &fresh_id);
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

    // 3. 3-way merge shot edits, selections/approvals, and first_frames.
    let take_shots: Vec<(String, String)> =
        project.takes.iter().map(|t| (t.id.clone(), t.shot_id.clone())).collect();
    let take_for_shot = |tid: &str, sid: &str| take_shots.iter().any(|(id, s)| id == tid && s == sid);
    for shot in &mut project.shots {
        let Some(disk_s) = disk_proj.shot(&shot.id) else { continue; };
        let base_s = base_project.and_then(|b| b.shot(&shot.id));
        merge_field(&mut shot.title, base_s.map(|b| &b.title), &disk_s.title);
        merge_field(&mut shot.direction, base_s.map(|b| &b.direction), &disk_s.direction);
        merge_field(&mut shot.duration_frames, base_s.map(|b| &b.duration_frames), &disk_s.duration_frames);
        merge_field(&mut shot.lines, base_s.map(|b| &b.lines), &disk_s.lines);
        merge_field(&mut shot.sheet_ids, base_s.map(|b| &b.sheet_ids), &disk_s.sheet_ids);
        merge_field(&mut shot.quality_tier, base_s.map(|b| &b.quality_tier), &disk_s.quality_tier);
        merge_field(&mut shot.blocking, base_s.map(|b| &b.blocking), &disk_s.blocking);
        merge_field(&mut shot.no_first_frame, base_s.map(|b| &b.no_first_frame), &disk_s.no_first_frame);
        merge_field(&mut shot.part_label, base_s.map(|b| &b.part_label), &disk_s.part_label);
        merge_field(&mut shot.act_label, base_s.map(|b| &b.act_label), &disk_s.act_label);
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

    // 4. 3-way merge dialogue line text/speaker/metadata + audio + audio_text_sha256.
    for line in &mut project.lines {
        let Some(disk_l) = disk_proj.line(&line.id) else { continue; };
        let base_l = base_project.and_then(|b| b.line(&line.id));
        merge_field(&mut line.speaker, base_l.map(|b| &b.speaker), &disk_l.speaker);
        merge_field(&mut line.text, base_l.map(|b| &b.text), &disk_l.text);
        merge_field(&mut line.tts_text, base_l.map(|b| &b.tts_text), &disk_l.tts_text);
        merge_field(&mut line.voice_id, base_l.map(|b| &b.voice_id), &disk_l.voice_id);
        merge_field(&mut line.subtitle_only, base_l.map(|b| &b.subtitle_only), &disk_l.subtitle_only);
        let adopt_audio = match base_l {
            Some(b) => disk_l.audio != b.audio && line.audio == b.audio,
            None => line.audio.is_none() && disk_l.audio.is_some(),
        };
        if adopt_audio {
            line.audio = disk_l.audio.clone();
            line.audio_text_sha256 = disk_l.audio_text_sha256.clone();
        }
    }

    // 5. Preserve externally added BGM candidates, 3-way merge labels, and merge selection.
    for disk_bgm in &disk_proj.chapter.bgm_candidates {
        if let Some(local_bgm) = project
            .chapter
            .bgm_candidates
            .iter_mut()
            .find(|c| c.id == disk_bgm.id)
        {
            let base_bgm = base_project.and_then(|b| b.chapter.bgm_candidate(&disk_bgm.id));
            merge_field(&mut local_bgm.label, base_bgm.map(|b| &b.label), &disk_bgm.label);
        } else if !base_project.is_some_and(|b| b.chapter.bgm_candidate(&disk_bgm.id).is_some()) {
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
            let _guard = WorkspaceLockGuard::acquire(&dir_clone).expect("acquire in panicking thread");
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
