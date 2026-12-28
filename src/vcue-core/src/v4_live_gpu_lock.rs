//! Per-workspace OS `flock` + in-process concurrency locks and persistent
//! `work/live_gpu_active.json` state for strict 1-job-at-a-time live GPU execution and
//! crash/timeout resume.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use vcue_job::canonicalize_path_best_effort;
use vcue_model::{load_json, save_json_atomic};

pub const LIVE_GPU_ACTIVE_REL_PATH: &str = "work/live_gpu_active.json";
const LIVE_GPU_LOCK_REL_PATH: &str = "work/.vcue_live_gpu.lock";
const WORKSPACE_MUTATION_LOCK_REL_PATH: &str = "work/.vcue_workspace_mutation.lock";

/// Persistent active-job record written to `work/live_gpu_active.json` BEFORE `POST /prompt`
/// and updated immediately with the server-assigned `prompt_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveGpuActiveJob {
    pub prompt_id: String,
    pub shot_id: String,
    pub tier: String,
    pub endpoint: String,
    pub started_at: String,
    pub pid: u32,
}

#[cfg(unix)]
mod unix_flock {
    use std::fs::File;
    use std::io::{Error, ErrorKind};
    use std::os::unix::io::AsRawFd;

    extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }

    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;
    const LOCK_UN: i32 = 8;

    pub struct OsFileLock(File);

    impl OsFileLock {
        pub fn try_acquire_nonblocking(file: File) -> std::io::Result<Option<Self>> {
            let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
            if rc == 0 {
                return Ok(Some(Self(file)));
            }
            let err = Error::last_os_error();
            if err.kind() == ErrorKind::WouldBlock || err.raw_os_error() == Some(11) {
                return Ok(None);
            }
            Err(err)
        }

        pub fn acquire_blocking(file: File) -> std::io::Result<Self> {
            let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX) };
            if rc != 0 {
                return Err(Error::last_os_error());
            }
            Ok(Self(file))
        }
    }

    impl Drop for OsFileLock {
        fn drop(&mut self) {
            let _ = unsafe { flock(self.0.as_raw_fd(), LOCK_UN) };
        }
    }
}

#[cfg(not(unix))]
mod unix_flock {
    use std::fs::File;

    pub struct OsFileLock(File);

    impl OsFileLock {
        pub fn try_acquire_nonblocking(file: File) -> std::io::Result<Option<Self>> {
            Ok(Some(Self(file)))
        }

        pub fn acquire_blocking(file: File) -> std::io::Result<Self> {
            Ok(Self(file))
        }
    }
}

fn active_workspaces_set() -> &'static Mutex<BTreeSet<PathBuf>> {
    static SET: OnceLock<Mutex<BTreeSet<PathBuf>>> = OnceLock::new();
    SET.get_or_init(|| Mutex::new(BTreeSet::new()))
}

fn mutation_mutex_map() -> &'static Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>> {
    static MAP: OnceLock<Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn canonical_ws_key(workspace_dir: &Path) -> PathBuf {
    canonicalize_path_best_effort(workspace_dir).unwrap_or_else(|| workspace_dir.to_path_buf())
}

fn open_lock_file(path: &Path) -> Result<File, String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create lock dir {}: {e}", parent.display()))?;
    }
    OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("open lock file {}: {e}", path.display()))
}

/// Exclusive non-blocking per-workspace live GPU execution lock (in-process + OS `flock`).
/// Refuses concurrent clicks/threads/processes immediately so at most ONE job runs at a time.
pub struct WorkspaceLiveLock {
    key: PathBuf,
    _os_lock: unix_flock::OsFileLock,
}

impl WorkspaceLiveLock {
    pub fn try_acquire(workspace_dir: &Path) -> Result<Self, String> {
        let key = canonical_ws_key(workspace_dir);
        {
            let mut set = active_workspaces_set()
                .lock()
                .map_err(|_| "live GPU workspace lock mutex poisoned".to_string())?;
            if !set.insert(key.clone()) {
                return Err(format!(
                    "active live GPU job already running in workspace '{}'",
                    workspace_dir.display()
                ));
            }
        }
        let lock_path = workspace_dir.join(LIVE_GPU_LOCK_REL_PATH);
        let file = match open_lock_file(&lock_path) {
            Ok(f) => f,
            Err(e) => {
                if let Ok(mut set) = active_workspaces_set().lock() {
                    set.remove(&key);
                }
                return Err(e);
            }
        };
        match unix_flock::OsFileLock::try_acquire_nonblocking(file) {
            Ok(Some(os_lock)) => Ok(Self {
                key,
                _os_lock: os_lock,
            }),
            Ok(None) => {
                if let Ok(mut set) = active_workspaces_set().lock() {
                    set.remove(&key);
                }
                Err(format!(
                    "active live GPU job already running in workspace '{}' (OS lock held)",
                    workspace_dir.display()
                ))
            }
            Err(e) => {
                if let Ok(mut set) = active_workspaces_set().lock() {
                    set.remove(&key);
                }
                Err(format!("acquire OS live GPU lock {}: {e}", lock_path.display()))
            }
        }
    }
}

impl Drop for WorkspaceLiveLock {
    fn drop(&mut self) {
        if let Ok(mut set) = active_workspaces_set().lock() {
            set.remove(&self.key);
        }
    }
}

/// Blocking per-workspace mutation lock serializing reload-merge-save of
/// `vcue_project.json` + `vcue_history.json`.
pub struct WorkspaceMutationLock {
    _in_proc_guard: MutexGuard<'static, ()>,
    _os_lock: unix_flock::OsFileLock,
}

impl WorkspaceMutationLock {
    pub fn acquire(workspace_dir: &Path) -> Result<Self, String> {
        let key = canonical_ws_key(workspace_dir);
        let mtx: Arc<Mutex<()>> = {
            let mut map = mutation_mutex_map()
                .lock()
                .map_err(|_| "workspace mutation lock map poisoned".to_string())?;
            Arc::clone(map.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))))
        };
        // Safety: Arc is kept alive permanently in the global OnceLock BTreeMap.
        let leaked_ref: &'static Mutex<()> = unsafe { &*(Arc::as_ptr(&mtx)) };
        let in_proc_guard = leaked_ref
            .lock()
            .map_err(|_| "workspace mutation mutex poisoned".to_string())?;
        let lock_path = workspace_dir.join(WORKSPACE_MUTATION_LOCK_REL_PATH);
        let file = open_lock_file(&lock_path)?;
        let os_lock = unix_flock::OsFileLock::acquire_blocking(file)
            .map_err(|e| format!("acquire workspace mutation lock {}: {e}", lock_path.display()))?;
        Ok(Self {
            _in_proc_guard: in_proc_guard,
            _os_lock: os_lock,
        })
    }
}

pub fn active_job_path(workspace_dir: &Path) -> PathBuf {
    workspace_dir.join(LIVE_GPU_ACTIVE_REL_PATH)
}

/// Reads `work/live_gpu_active.json` if present.
pub fn read_active_live_gpu_job(workspace_dir: &Path) -> Result<Option<LiveGpuActiveJob>, String> {
    let path = active_job_path(workspace_dir);
    if !path.is_file() {
        return Ok(None);
    }
    load_json::<LiveGpuActiveJob>(&path)
        .map(Some)
        .map_err(|e| format!("read {}: {e}", path.display()))
}

/// Atomically writes `work/live_gpu_active.json`.
pub fn write_active_live_gpu_job(
    workspace_dir: &Path,
    active: &LiveGpuActiveJob,
) -> Result<(), String> {
    let path = active_job_path(workspace_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create work dir {}: {e}", parent.display()))?;
    }
    save_json_atomic(&path, active)
        .map(|_| ())
        .map_err(|e| format!("save {}: {e}", path.display()))
}

/// Removes `work/live_gpu_active.json` if it exists.
pub fn clear_active_live_gpu_job(workspace_dir: &Path) {
    let path = active_job_path(workspace_dir);
    let _ = fs::remove_file(path);
}
