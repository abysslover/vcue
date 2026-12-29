//! Cross-process OS `flock` + in-process per-workspace mutex lock (`work/.vcue_workspace.lock`)
//! and full 3-way disk-aware merge save for `ProjectV4`.
//!
//! Serializes all `vcue_project.json` + `vcue_history.json` mutations across GUI, Web Studio,
//! CLI, and live GPU writers with a 5-second lock timeout (preventing indefinite hangs),
//! automatic mutex poison recovery, and kernel-guaranteed lock release on process crash.

use crate::v4_live_gpu_lock::{canonical_ws_key, open_lock_file, OsFileLock};
use crate::v4_workflow::{load_v4_workspace, save_v4_workspace_pair_unlocked};
use crate::v4_workspace_merge_ops::{merge_external_disk_history, merge_external_disk_project};
use std::collections::BTreeMap;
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
            if let Ok(disk_hist) = ProjectHistoryV4::load(&history_path) {
                merge_external_disk_history(&disk_hist, history);
            }
            if let Ok(disk_proj) = ProjectV4::load(&project_path) {
                if disk_proj.validate().is_ok() {
                    merge_external_disk_project(base_project, &disk_proj, project, history);
                    merged_disk_proj = Some(disk_proj);
                }
            }
        }
    }

    save_v4_workspace_pair_unlocked(root, project, history)?;

    let new_sha = workspace_project_sha256(root)
        .ok_or_else(|| format!("saved {} but failed to compute SHA-256", project_path.display()))?;
    Ok((new_sha, merged_disk_proj))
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
