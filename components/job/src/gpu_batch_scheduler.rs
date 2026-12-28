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

/// Single render job item compatible with `jobs/*.json` (`{out, make, args}`) plus optional
/// `ProjectV4` registration targets (`shot_id`, `tier`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RenderBatchJob {
    pub out: String,
    pub make: String,
    pub args: Value,
    #[serde(default)]
    pub shot_id: Option<String>,
    #[serde(default)]
    pub tier: Option<String>,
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

/// Resolves the shared GPU lock file path `<TMPDIR>/g9/<machine>.lock` matching `go.py`.
/// Always resolves via `std::env::temp_dir()` (honoring `TMPDIR`), never hardcoding system temp paths.
pub fn gpu_machine_lock_path(machine: &str) -> PathBuf {
    let clean: String = machine
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let stem = if clean.is_empty() { "gpu1" } else { clean.as_str() };
    std::env::temp_dir().join("g9").join(format!("{stem}.lock"))
}

#[cfg(unix)]
mod unix_gpu_flock {
    use std::fs::File;
    use std::os::unix::io::AsRawFd;

    extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }

    const LOCK_EX: i32 = 2;
    const LOCK_UN: i32 = 8;

    pub struct GpuFlockGuard(File);

    impl GpuFlockGuard {
        pub fn lock_blocking(file: File) -> std::io::Result<Self> {
            let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX) };
            if rc != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(Self(file))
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

    pub struct GpuFlockGuard(File);

    impl GpuFlockGuard {
        pub fn lock_blocking(file: File) -> std::io::Result<Self> {
            Ok(Self(file))
        }
    }
}

/// RAII exclusive OS `flock` guard on `<TMPDIR>/g9/<machine>.lock` (or a caller-supplied path).
pub struct GpuMachineLock {
    pub path: PathBuf,
    _guard: unix_gpu_flock::GpuFlockGuard,
}

impl GpuMachineLock {
    /// Acquires an exclusive blocking OS `flock` on `<TMPDIR>/g9/<machine>.lock`.
    pub fn acquire_for_machine(machine: &str) -> JobResult<Self> {
        let path = gpu_machine_lock_path(machine);
        Self::acquire_path(&path)
    }

    /// Acquires an exclusive blocking OS `flock` on an explicit lock file path.
    pub fn acquire_path(path: &Path) -> JobResult<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| JobError::Io {
                path: parent.display().to_string(),
                source,
            })?;
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(path)
            .map_err(|source| JobError::Io {
                path: path.display().to_string(),
                source,
            })?;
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
}
