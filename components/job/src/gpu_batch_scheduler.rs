//! GPU batch portion scheduler and cross-process `$TMPDIR/g9/<machine>.lock` `flock` guard,
//! ported directly from `go.py`.
//!
//! Splits pending still/film jobs into homogeneous ~80-second portions (`still` first, then
//! `film`), acquiring `<TMPDIR>/g9/<machine>.lock` via OS `flock(LOCK_EX)` for each portion and
//! releasing it between portions so VCUE and other processes share the GPU fairly without overlap.

use crate::{JobError, JobResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};

/// Default target duration budget per GPU lock portion (matches `go.py` `< 80`).
pub const DEFAULT_PORTION_BUDGET_SECS: f64 = 80.0;
/// Default pause between releasing and re-acquiring the GPU lock (matches `go.py` `time.sleep(1.5)`).
pub const DEFAULT_PORTION_RELEASE_PAUSE_MS: u64 = 1500;

fn default_select_true() -> bool {
    true
}

fn is_true(v: &bool) -> bool {
    *v
}

/// Single render job item compatible with `jobs/*.json` (`{out, make, args}`) plus optional
/// `ProjectV4` registration targets (`shot_id`, `tier`, `select`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RenderBatchJob {
    pub out: String,
    pub make: String,
    pub args: Value,
    #[serde(default)]
    pub shot_id: Option<String>,
    #[serde(default)]
    pub tier: Option<String>,
    #[serde(default = "default_select_true", skip_serializing_if = "is_true")]
    pub select: bool,
}

impl RenderBatchJob {
    /// Estimates job runtime in seconds using `go.py`'s exact heuristic:
    /// - `still` -> 9.0 s
    /// - `film` -> `8.0 + n * 0.24` s
    pub fn estimated_cost_secs(&self) -> f64 {
        if self.make.eq_ignore_ascii_case("still") {
            9.0
        } else {
            let n = self
                .args
                .get("n")
                .or_else(|| self.args.get("frames"))
                .and_then(Value::as_u64)
                .unwrap_or(90) as f64;
            8.0 + n * 0.24
        }
    }
}

/// Partitions `jobs` into homogeneous ~`budget_secs` portions matching `go.py`:
/// 1. Stable-sorts `still` jobs before non-`still` (`film`) jobs.
/// 2. Packs consecutive jobs of the same `make` into a portion while
///    `portion_cost + next_cost < budget_secs`.
pub fn partition_jobs_into_portions(
    mut jobs: Vec<RenderBatchJob>,
    budget_secs: f64,
) -> Vec<Vec<RenderBatchJob>> {
    let budget = if budget_secs.is_finite() && budget_secs > 0.0 {
        budget_secs
    } else {
        DEFAULT_PORTION_BUDGET_SECS
    };
    jobs.sort_by_key(|j| !j.make.eq_ignore_ascii_case("still"));

    let mut portions: Vec<Vec<RenderBatchJob>> = Vec::new();
    let mut current_cost = 0.0f64;

    for job in jobs {
        let cost = job.estimated_cost_secs();
        let can_append = portions.last().is_some_and(|last| {
            last.first()
                .is_some_and(|first| first.make.eq_ignore_ascii_case(&job.make))
                && (current_cost + cost < budget)
        });
        if can_append {
            if let Some(last) = portions.last_mut() {
                last.push(job);
                current_cost += cost;
            }
        } else {
            current_cost = cost;
            portions.push(vec![job]);
        }
    }
    portions
}

/// Single canonical GPU lock/checkpoint stem for a node or machine name.
/// Local node aliases (`"local"`, `"local_a6000"`, case-insensitive) always map to `"local"`
/// so `render-batch-queue`, `live-gpu-still`, `live-gpu-shot`, and `go.py` all share
/// `$TMPDIR/g9/local.lock` and `work/render_batch_active_local.json`.
pub fn canonical_gpu_machine_name(node_or_machine: &str) -> String {
    let trimmed = node_or_machine.trim();
    if trimmed.eq_ignore_ascii_case("local") || trimmed.eq_ignore_ascii_case("local_a6000") {
        return "local".to_string();
    }
    let clean: String = trimmed
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if clean.is_empty() {
        "gpu1".to_string()
    } else {
        clean
    }
}

/// Resolves the shared GPU lock file path `$TMPDIR/g9/<machine>.lock` matching `go.py`.
/// Refuses to fall back when `TMPDIR` is unset or empty so VCUE always shares the exact lock
/// directory with `go.py` and other processes.
pub fn gpu_machine_lock_path(machine: &str) -> JobResult<PathBuf> {
    let tmpdir = std::env::var_os("TMPDIR").filter(|v| !v.is_empty()).ok_or_else(|| {
        JobError::Task(
            "TMPDIR environment variable must be set to the same TMPDIR used by the batch queue (set TMPDIR and restart VCUE) / 대기열과 같은 TMPDIR 환경 변수를 설정하고 다시 실행하십시오"
                .to_string(),
        )
    })?;
    let stem = canonical_gpu_machine_name(machine);
    Ok(PathBuf::from(tmpdir).join("g9").join(format!("{stem}.lock")))
}

#[cfg(unix)]
mod unix_gpu_flock {
    use std::fs::File;
    use std::io::{Error, ErrorKind};
    use std::os::unix::io::AsRawFd;

    extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }

    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;
    const LOCK_UN: i32 = 8;

    pub struct GpuFlockGuard(File);

    impl GpuFlockGuard {
        pub fn lock_blocking(file: File) -> std::io::Result<Self> {
            let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX) };
            if rc != 0 {
                return Err(Error::last_os_error());
            }
            Ok(Self(file))
        }

        pub fn try_lock_nonblocking(file: File) -> std::io::Result<Option<Self>> {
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
    }

    impl Drop for GpuFlockGuard {
        fn drop(&mut self) {
            let _ = unsafe { flock(self.0.as_raw_fd(), LOCK_UN) };
        }
    }
}

#[cfg(not(unix))]
mod unix_gpu_flock {
    use std::fs::File;

    pub struct GpuFlockGuard(#[allow(dead_code)] File);

    impl GpuFlockGuard {
        pub fn lock_blocking(file: File) -> std::io::Result<Self> {
            Ok(Self(file))
        }

        pub fn try_lock_nonblocking(file: File) -> std::io::Result<Option<Self>> {
            Ok(Some(Self(file)))
        }
    }
}

/// RAII exclusive OS `flock` guard on `$TMPDIR/g9/<machine>.lock` (or a caller-supplied path).
pub struct GpuMachineLock {
    pub path: PathBuf,
    _guard: unix_gpu_flock::GpuFlockGuard,
}

impl GpuMachineLock {
    /// Acquires an exclusive blocking OS `flock` on `$TMPDIR/g9/<machine>.lock`.
    pub fn acquire_for_machine(machine: &str) -> JobResult<Self> {
        let path = gpu_machine_lock_path(machine)?;
        Self::acquire_path(&path)
    }

    /// Attempts to acquire an exclusive non-blocking OS `flock` on `$TMPDIR/g9/<machine>.lock`,
    /// returning an error immediately if another process (e.g. `render-batch-queue` or `go.py`)
    /// currently holds the lock.
    pub fn try_acquire_for_machine(machine: &str) -> JobResult<Self> {
        let path = gpu_machine_lock_path(machine)?;
        Self::try_acquire_path(&path)
    }

    /// Acquires an exclusive blocking OS `flock` on an explicit lock file path.
    pub fn acquire_path(path: &Path) -> JobResult<Self> {
        let file = open_gpu_lock_file(path)?;
        let guard = unix_gpu_flock::GpuFlockGuard::lock_blocking(file).map_err(|source| {
            JobError::Io {
                path: path.display().to_string(),
                source,
            }
        })?;
        Ok(Self {
            path: path.to_path_buf(),
            _guard: guard,
        })
    }

    /// Attempts to acquire an exclusive non-blocking OS `flock` on an explicit lock file path.
    pub fn try_acquire_path(path: &Path) -> JobResult<Self> {
        let file = open_gpu_lock_file(path)?;
        match unix_gpu_flock::GpuFlockGuard::try_lock_nonblocking(file) {
            Ok(Some(guard)) => Ok(Self {
                path: path.to_path_buf(),
                _guard: guard,
            }),
            Ok(None) => Err(JobError::Task(format!(
                "GPU machine lock '{}' is currently held by another process",
                path.display()
            ))),
            Err(source) => Err(JobError::Io {
                path: path.display().to_string(),
                source,
            }),
        }
    }
}

fn open_gpu_lock_file(path: &Path) -> JobResult<std::fs::File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| JobError::Io {
            path: parent.display().to_string(),
            source,
        })?;
    }
    OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(path)
        .map_err(|source| JobError::Io {
            path: path.display().to_string(),
            source,
        })
}
