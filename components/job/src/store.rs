//! Per-job atomic JSON persistence, chmod 0600, Take records, and exclusive per-job collect lock.

use crate::time::{now_epoch_secs, now_rfc3339};
use crate::{JobError, JobResult};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const SCHEMA_JOB: &str = "vcue.job/v1";
pub const SCHEMA_JOB_SPEC: &str = "vcue.job_spec/v1";
pub const SCHEMA_TAKE: &str = "vcue.take/v1";

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Planned,
    Submitted,
    Done,
    Failed,
    Lost,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobWant {
    pub kind: String,
    pub segment_id: String,
    pub size: [u32; 2],
    pub frames: u32,
    pub mode: String,
    pub seed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobHistoryEntry {
    pub at: String,
    pub state: JobState,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobOutput {
    pub file: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobRecord {
    pub schema: String,
    pub id: String,
    pub want: JobWant,
    #[serde(default)]
    pub input_sha: Vec<String>,
    pub target_gpu: String,
    pub state: JobState,
    pub tries: u32,
    #[serde(default)]
    pub history: Vec<JobHistoryEntry>,
    #[serde(default)]
    pub output: Option<JobOutput>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobSpec {
    pub schema: String,
    pub job_id: String,
    pub workflow: Value,
    pub workflow_sha: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    pub max_tries: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TakeRecord {
    pub schema: String,
    pub id: String,
    pub segment_id: String,
    pub kind: String,
    pub job_id: String,
    pub target_gpu: String,
    pub width: u32,
    pub height: u32,
    pub frames: u32,
    pub seed: u64,
    pub output: JobOutput,
    pub seconds: f64,
}

#[derive(Debug, Clone)]
pub struct JobStore {
    root: PathBuf,
    lock_stale_secs: i64,
}

impl JobStore {
    pub fn new(workspace_dir: impl AsRef<Path>) -> Self {
        Self {
            root: workspace_dir.as_ref().to_path_buf(),
            lock_stale_secs: 600,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn jobs_dir(&self) -> PathBuf {
        self.root.join("jobs")
    }

    pub fn takes_dir(&self) -> PathBuf {
        self.root.join("takes")
    }

    pub fn job_path(&self, id: &str) -> PathBuf {
        self.jobs_dir().join(format!("{id}.json"))
    }

    pub fn spec_path(&self, id: &str) -> PathBuf {
        self.jobs_dir().join(format!("{id}.spec.json"))
    }

    pub fn take_dir(&self, take_id: &str) -> PathBuf {
        self.takes_dir().join(take_id)
    }

    pub fn take_json_path(&self, take_id: &str) -> PathBuf {
        self.take_dir(take_id).join("take.json")
    }

    pub fn ensure_dirs(&self) -> JobResult<()> {
        for dir in [self.jobs_dir(), self.takes_dir()] {
            fs::create_dir_all(&dir).map_err(|source| JobError::Io {
                path: dir.display().to_string(),
                source,
            })?;
        }
        Ok(())
    }

    pub fn load_job(&self, id: &str) -> JobResult<JobRecord> {
        load_json_exact(&self.job_path(id))
    }

    pub fn save_job(&self, job: &JobRecord) -> JobResult<()> {
        save_json_atomic_0600(&self.job_path(&job.id), job)
    }

    /// Cancel a non-terminal (`Planned`, `Submitted`, or `Lost`) job by transitioning it
    /// to `JobState::Failed` with `error = Some("cancelled: <reason>")` and an atomic history entry.
    pub fn cancel_job(&self, job_id: &str, reason: &str) -> JobResult<JobRecord> {
        let mut job = self.load_job(job_id)?;
        if !matches!(
            job.state,
            JobState::Planned | JobState::Submitted | JobState::Lost
        ) {
            return Err(JobError::Task(format!(
                "cannot cancel job '{job_id}' in terminal state {:?}",
                job.state
            )));
        }
        let msg = format!("cancelled: {reason}");
        job.state = JobState::Failed;
        job.error = Some(msg.clone());
        job.history.push(JobHistoryEntry {
            at: now_rfc3339(),
            state: JobState::Failed,
            note: Some(msg),
        });
        self.save_job(&job)?;
        Ok(job)
    }

    pub fn load_spec(&self, id: &str) -> JobResult<JobSpec> {
        load_json_exact(&self.spec_path(id))
    }

    pub fn save_spec(&self, spec: &JobSpec) -> JobResult<()> {
        save_json_atomic_0600(&self.spec_path(&spec.job_id), spec)
    }

    pub fn load_take(&self, take_id: &str) -> JobResult<Option<TakeRecord>> {
        let p = self.take_json_path(take_id);
        if !p.exists() {
            return Ok(None);
        }
        Ok(Some(load_json_exact(&p)?))
    }

    pub fn save_take_output(
        &self,
        take_id: &str,
        file_name: &str,
        bytes: &[u8],
    ) -> JobResult<PathBuf> {
        let p = self.take_dir(take_id).join(file_name);
        write_bytes_atomic_0600(&p, bytes)?;
        Ok(p)
    }

    pub fn save_take_json(&self, take: &TakeRecord) -> JobResult<()> {
        save_json_atomic_0600(&self.take_json_path(&take.id), take)
    }

    pub fn list_all_jobs(&self) -> JobResult<Vec<JobRecord>> {
        let dir = self.jobs_dir();
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut paths = Vec::new();
        for entry in fs::read_dir(&dir).map_err(|source| JobError::Io {
            path: dir.display().to_string(),
            source,
        })? {
            let entry = entry.map_err(|source| JobError::Io {
                path: dir.display().to_string(),
                source,
            })?;
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if path.is_file()
                && !name.starts_with('.')
                && !name.ends_with(".spec.json")
                && name.ends_with(".json")
            {
                paths.push(path);
            }
        }
        paths.sort();
        let mut out: Vec<JobRecord> = Vec::with_capacity(paths.len());
        for p in paths {
            out.push(load_json_exact(&p)?);
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    pub fn try_acquire_collect_lock(&self, job_id: &str) -> JobResult<Option<CollectLock>> {
        self.ensure_dirs()?;
        let lock_path = self.jobs_dir().join(format!(".collect.{job_id}.lock"));
        for attempt in 0..2 {
            match OpenOptions::new().create_new(true).write(true).open(&lock_path) {
                Ok(mut f) => {
                    let payload = format!("{}:{}\n", std::process::id(), now_epoch_secs());
                    let _ = f.write_all(payload.as_bytes());
                    let _ = f.sync_all();
                    set_mode_0600(&lock_path)?;
                    return Ok(Some(CollectLock { path: lock_path }));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if attempt == 0 && self.is_lock_stale(&lock_path) {
                        let _ = fs::remove_file(&lock_path);
                        continue;
                    }
                    return Ok(None);
                }
                Err(source) => {
                    return Err(JobError::Io {
                        path: lock_path.display().to_string(),
                        source,
                    });
                }
            }
        }
        Ok(None)
    }

    fn is_lock_stale(&self, path: &Path) -> bool {
        let Ok(content) = fs::read_to_string(path) else {
            return false;
        };
        let parts: Vec<&str> = content.trim().split(':').collect();
        if parts.len() != 2 {
            return false;
        }
        parts[1]
            .parse::<i64>()
            .map(|ts| now_epoch_secs().saturating_sub(ts) > self.lock_stale_secs)
            .unwrap_or(false)
    }
}

#[derive(Debug)]
pub struct CollectLock {
    path: PathBuf,
}

impl Drop for CollectLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub(crate) fn load_json_exact<T: DeserializeOwned>(path: &Path) -> JobResult<T> {
    let raw = fs::read_to_string(path).map_err(|source| JobError::Io {
        path: path.display().to_string(),
        source,
    })?;
    serde_json::from_str(&raw).map_err(JobError::Json)
}

pub(crate) fn save_json_atomic_0600<T: Serialize>(path: &Path, value: &T) -> JobResult<()> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    write_bytes_atomic_0600(path, &bytes)
}

pub(crate) fn write_bytes_atomic_0600(path: &Path, bytes: &[u8]) -> JobResult<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(parent).map_err(|source| JobError::Io {
            path: parent.display().to_string(),
            source,
        })?;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("vcue_file");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));

    let res = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new().create_new(true).write(true).open(&tmp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(source) = res {
        let _ = fs::remove_file(&tmp_path);
        return Err(JobError::Io {
            path: tmp_path.display().to_string(),
            source,
        });
    }
    if let Err(e) = set_mode_0600(&tmp_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    fs::rename(&tmp_path, path).map_err(|source| {
        let _ = fs::remove_file(&tmp_path);
        JobError::Io {
            path: path.display().to_string(),
            source,
        }
    })?;
    Ok(())
}

pub(crate) fn set_mode_0600(path: &Path) -> JobResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|source| {
            JobError::Io {
                path: path.display().to_string(),
                source,
            }
        })?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}
