//! Per-workspace OS `flock` + in-process concurrency locks and persistent
//! `work/live_gpu_active.json` state for strict 1-job-at-a-time live GPU execution and
//! crash/timeout resume.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_audio::read_wav_header;
use vcue_job::crypto::{uuid_v5, VCUE_JOB_NAMESPACE};
use vcue_job::{
    canonicalize_path_best_effort, resolve_live_gpu_endpoint, validate_approved_live_endpoint,
    validate_downloaded_media, ExpectedMediaKind, LiveCancelOutcome, LiveComfyAdapter,
    LiveGpuTimeouts,
};
use vcue_model::{load_json, save_json_atomic, FileRef, RoleBoundInput};
use vcue_splice::{check_cancelled, find_ffmpeg_bin, probe_video_info_cancellable};

pub const LIVE_GPU_ACTIVE_REL_PATH: &str = "work/live_gpu_active.json";
pub const SUBMISSION_STATE_UNCERTAIN: &str = "submission_uncertain";
pub const SUBMISSION_STATE_CONFIRMED: &str = "submission_confirmed";
const LIVE_GPU_LOCK_REL_PATH: &str = "work/.vcue_live_gpu.lock";

/// Mints a fresh unique ComfyUI `prompt_id` for every new submission or retry (mixing wall-clock
/// nanoseconds, process ID, and an atomic counter) so retries never read stale `/history/{id}`
/// failure records from a previous failed attempt. Resumes MUST keep the checkpoint's stored ID.
pub(crate) fn mint_fresh_prompt_id(scope: &str, fingerprint: &str) -> String {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    uuid_v5(
        &VCUE_JOB_NAMESPACE,
        format!("{scope}:{fingerprint}:pid={pid}:t={nanos}:seq={seq}").as_bytes(),
    )
}

fn default_submission_uncertain() -> String {
    SUBMISSION_STATE_UNCERTAIN.to_string()
}

/// Persistent active-job record written to `work/live_gpu_active.json` BEFORE `POST /prompt`
/// (`submission_state = "submission_uncertain"`) and updated immediately with the server-assigned
/// `prompt_id` + `"submission_confirmed"` on HTTP 2xx. Preserves original request metadata
/// (`prompt`, `tier`, `seed`, `workflow_sha`, `mode_kind`) for safe resume (P1-3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveGpuActiveJob {
    pub prompt_id: String,
    pub shot_id: String,
    pub tier: String,
    pub endpoint: String,
    pub started_at: String,
    pub pid: u32,
    #[serde(default = "default_submission_uncertain")]
    pub submission_state: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub seed: u64,
    #[serde(default)]
    pub workflow_sha: String,
    #[serde(default)]
    pub mode_kind: String,
    #[serde(default)]
    pub inputs: Vec<FileRef>,
    #[serde(default)]
    pub guidance_used: Option<FileRef>,
    #[serde(default)]
    pub uploaded_files: Vec<String>,
    #[serde(default)]
    pub steps: Option<u32>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub frames: Option<u32>,
    #[serde(default)]
    pub role_inputs: Vec<RoleBoundInput>,
    #[serde(default)]
    pub out_path: Option<String>,
}

impl LiveGpuActiveJob {
    pub fn is_submission_confirmed(&self) -> bool {
        self.submission_state == SUBMISSION_STATE_CONFIRMED
    }

    pub fn is_submission_uncertain(&self) -> bool {
        !self.is_submission_confirmed()
    }
}

#[cfg(unix)]
mod unix_flock {
    use std::fs::File;
    use std::io::{Error, ErrorKind};
    use std::os::unix::io::AsRawFd;
    use std::thread;
    use std::time::{Duration, Instant};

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

        pub fn acquire_with_timeout(file: File, timeout: Duration) -> std::io::Result<Self> {
            let deadline = Instant::now() + timeout;
            let mut backoff = Duration::from_millis(5);
            loop {
                let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
                if rc == 0 {
                    return Ok(Self(file));
                }
                let err = Error::last_os_error();
                if err.kind() != ErrorKind::WouldBlock && err.raw_os_error() != Some(11) {
                    return Err(err);
                }
                let now = Instant::now();
                if now >= deadline {
                    return Err(Error::new(
                        ErrorKind::TimedOut,
                        "timed out waiting for OS file lock",
                    ));
                }
                let rem = deadline.saturating_duration_since(now);
                thread::sleep(backoff.min(rem));
                backoff = (backoff * 2).min(Duration::from_millis(50));
            }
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
    use std::time::Duration;

    pub struct OsFileLock(#[allow(dead_code)] File);

    impl OsFileLock {
        pub fn try_acquire_nonblocking(file: File) -> std::io::Result<Option<Self>> {
            Ok(Some(Self(file)))
        }

        pub fn acquire_with_timeout(file: File, _timeout: Duration) -> std::io::Result<Self> {
            Ok(Self(file))
        }
    }
}

pub(crate) use unix_flock::OsFileLock;
pub(crate) use vcue_job::{
    canonical_node_gpu_stem, node_gpu_lock_path, try_acquire_node_gpu_lock,
};

fn active_workspaces_set() -> &'static Mutex<BTreeSet<PathBuf>> {
    static SET: OnceLock<Mutex<BTreeSet<PathBuf>>> = OnceLock::new();
    SET.get_or_init(|| Mutex::new(BTreeSet::new()))
}

pub(crate) fn canonical_ws_key(workspace_dir: &Path) -> PathBuf {
    canonicalize_path_best_effort(workspace_dir).unwrap_or_else(|| workspace_dir.to_path_buf())
}

pub(crate) fn open_lock_file(path: &Path) -> Result<File, String> {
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

pub(crate) fn clear_active_live_gpu_job_and_preserve_orphan(
    workspace_dir: &Path,
    prefix: &str,
    ext: &str,
    bytes: &[u8],
    tmp_path: &Path,
    tmp_guard: &mut TempFileGuard,
    reason: String,
) -> String {
    let note = match crate::still_image_correction::preserve_bytes_unique(
        &workspace_dir.join("work"),
        prefix,
        ext,
        bytes,
    ) {
        Ok(p) => format!("generated {ext} preserved at '{}'", p.display()),
        Err(pe) => format!("failed to preserve {ext} under work/: {pe}"),
    };
    let _ = fs::remove_file(tmp_path);
    tmp_guard.disarm();
    clear_active_live_gpu_job(workspace_dir);
    format!("{reason}; {note} and active job record cleared")
}

/// Removes `work/live_gpu_active.json` if it exists.
pub fn clear_active_live_gpu_job(workspace_dir: &Path) {
    let path = active_job_path(workspace_dir);
    let _ = fs::remove_file(path);
}

/// Explicitly discards `work/live_gpu_active.json` ONLY when `explicit_user_confirmed == true`.
/// Intended for clearing a stuck `"submission_uncertain"` active record after the user verifies
/// the ComfyUI server is idle. Returns `Ok(true)` if a record existed and was removed, `Ok(false)`
/// if no active record existed.
pub fn discard_active_live_gpu_record(
    root: &Path,
    explicit_user_confirmed: bool,
) -> Result<bool, String> {
    if !explicit_user_confirmed {
        return Err(
            "discard active live GPU record refused: explicit user confirmation (explicit_user_confirmed=true) is required"
                .to_string(),
        );
    }
    let _live_lock = WorkspaceLiveLock::try_acquire(root)?;
    let existed = active_job_path(root).is_file();
    if existed {
        clear_active_live_gpu_job(root);
    }
    Ok(existed)
}

/// Validated on-disk media properties produced by [`validate_live_media_file`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbedLiveMedia {
    pub format: String,
    pub width: u32,
    pub height: u32,
    pub frame_count: u32,
    pub sha256: String,
    pub byte_len: u64,
}

pub(crate) struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    pub(crate) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

static TEMP_DOWNLOAD_SEQ: AtomicU64 = AtomicU64::new(1);

/// Atomically creates a process-unique temporary download file under `workspace_dir` using
/// `O_CREAT | O_EXCL` (`create_new(true)`), PID, caller-supplied `nanos`, an atomic sequence
/// counter, and the caller's exact target `ext` (so concurrent threads/workers writing `.png`
/// or `.mp4` in the same nanosecond can never collide).
pub fn create_unique_temp_download_file_with_nanos(
    workspace_dir: &Path,
    ext: &str,
    nanos: u128,
) -> Result<(PathBuf, File), String> {
    let pid = std::process::id();
    let clean_ext = ext.trim().trim_start_matches('.');
    let clean_ext = if clean_ext.is_empty() { "bin" } else { clean_ext };
    for _ in 0..10_000 {
        let seq = TEMP_DOWNLOAD_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = workspace_dir.join(format!(".vcue_live_dl_{pid}_{nanos}_{seq}.{clean_ext}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!(
                    "create temp download {}: {e}",
                    candidate.display()
                ))
            }
        }
    }
    Err(format!(
        "exhausted unique temp download filename attempts under {}",
        workspace_dir.display()
    ))
}

pub(crate) fn create_unique_temp_download_file(
    workspace_dir: &Path,
    ext: &str,
) -> Result<(PathBuf, File), String> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    create_unique_temp_download_file_with_nanos(workspace_dir, ext, nanos)
}

/// Validates a downloaded media file on disk (MP4 via pure-Rust container check + `ffprobe`,
/// PNG via signature + IHDR + IEND, WAV via RIFF/WAVE + `read_wav_header`).
pub fn validate_live_media_file(
    path: &Path,
    expected: ExpectedMediaKind,
    cancel: Option<&AtomicBool>,
) -> Result<ProbedLiveMedia, String> {
    check_cancelled(cancel).map_err(|e| format!("live GPU validation cancelled: {e}"))?;
    let meta = fs::metadata(path)
        .map_err(|e| format!("stat downloaded media {}: {e}", path.display()))?;
    if meta.len() == 0 {
        return Err(format!(
            "downloaded media is empty (0 bytes): {}",
            path.display()
        ));
    }
    let bytes = fs::read(path)
        .map_err(|e| format!("read downloaded media {}: {e}", path.display()))?;
    let verified = validate_downloaded_media(&bytes, expected)
        .map_err(|e| format!("media container check failed: {e}"))?;

    match expected {
        ExpectedMediaKind::Mp4 => {
            let ffmpeg = find_ffmpeg_bin().map_err(|e| format!("locate ffmpeg/ffprobe: {e}"))?;
            let probed = probe_video_info_cancellable(&ffmpeg, path, cancel)
                .map_err(|e| format!("ffprobe video verification failed: {e}"))?;
            if probed.width == 0 || probed.height == 0 || probed.frame_count == 0 {
                return Err(format!(
                    "ffprobe reported invalid video stream ({}x{}, {} frames)",
                    probed.width, probed.height, probed.frame_count
                ));
            }
            Ok(ProbedLiveMedia {
                format: "mp4".to_string(),
                width: probed.width,
                height: probed.height,
                frame_count: probed.frame_count,
                sha256: verified.sha256,
                byte_len: meta.len(),
            })
        }
        ExpectedMediaKind::Png => Ok(ProbedLiveMedia {
            format: "png".to_string(),
            width: verified.width,
            height: verified.height,
            frame_count: 1,
            sha256: verified.sha256,
            byte_len: meta.len(),
        }),
        ExpectedMediaKind::Wav => {
            let hdr = read_wav_header(path)
                .map_err(|e| format!("WAV header verification failed: {e}"))?;
            if hdr.sample_rate == 0 || hdr.channels == 0 || hdr.duration_sec() <= 0.0 {
                return Err(
                    "WAV header reported zero sample rate, channels, or duration".to_string()
                );
            }
            Ok(ProbedLiveMedia {
                format: "wav".to_string(),
                width: 0,
                height: 0,
                frame_count: 0,
                sha256: verified.sha256,
                byte_len: meta.len(),
            })
        }
    }
}

const RESUME_ACTION_HINT: &str = "collect previous result (resume with original prompt/tier/out) or cancel/discard (--discard-active --confirm-single-click) / 이전 결과 받기(원래 프롬프트/등급/경로로 재개) 또는 취소/기록 폐기(--discard-active --confirm-single-click)";

pub(crate) struct ResumeMatchSpec<'a> {
    pub shot_id: &'a str,
    pub tier: &'a str,
    pub prompt: &'a str,
    pub mode_kind: &'a str,
    pub endpoint: &'a str,
    pub seed: u64,
    pub steps: Option<u32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub frames: Option<u32>,
    pub input_sha256s: &'a [String],
    pub role_inputs: &'a [RoleBoundInput],
    pub out_path: Option<&'a str>,
}

pub(crate) fn validate_resume_request_matches(
    prev: &LiveGpuActiveJob,
    incoming: &ResumeMatchSpec<'_>,
) -> Result<(), String> {
    if prev.shot_id != incoming.shot_id {
        return Err(format!(
            "active live GPU job already running on server for shot '{}' (prompt_id='{}'); before starting '{}', {RESUME_ACTION_HINT}",
            prev.shot_id, prev.prompt_id, incoming.shot_id
        ));
    }
    if prev.endpoint != incoming.endpoint {
        return Err(format!(
            "active live GPU job mismatch for prompt_id '{}': active endpoint '{}' != requested '{}'; {RESUME_ACTION_HINT}",
            prev.prompt_id, prev.endpoint, incoming.endpoint
        ));
    }
    if !prev.tier.eq_ignore_ascii_case(incoming.tier) {
        return Err(format!(
            "active live GPU job mismatch for shot '{}' (prompt_id='{}'): active tier '{}' != requested tier '{}'; {RESUME_ACTION_HINT}",
            prev.shot_id, prev.prompt_id, prev.tier, incoming.tier
        ));
    }
    if !prev.prompt.is_empty() && prev.prompt != incoming.prompt {
        return Err(format!(
            "active live GPU job mismatch for shot '{}' (prompt_id='{}'): active prompt differs from requested prompt; {RESUME_ACTION_HINT}",
            prev.shot_id, prev.prompt_id
        ));
    }
    if !prev.mode_kind.is_empty() && prev.mode_kind != incoming.mode_kind {
        return Err(format!(
            "active live GPU job mismatch for shot '{}' (prompt_id='{}'): active mode '{}' != requested mode '{}'; {RESUME_ACTION_HINT}",
            prev.shot_id, prev.prompt_id, prev.mode_kind, incoming.mode_kind
        ));
    }
    if prev.seed != incoming.seed {
        return Err(format!(
            "active live GPU job mismatch for shot '{}' (prompt_id='{}'): active seed {} != requested seed {}; {RESUME_ACTION_HINT}",
            prev.shot_id, prev.prompt_id, prev.seed, incoming.seed
        ));
    }
    if prev.out_path.as_deref() != incoming.out_path {
        return Err(format!(
            "active live GPU job mismatch for shot '{}' (prompt_id='{}'): active out_path {:?} != requested out_path {:?}; {RESUME_ACTION_HINT}",
            prev.shot_id, prev.prompt_id, prev.out_path, incoming.out_path
        ));
    }
    if let (Some(ps), Some(is)) = (prev.steps, incoming.steps) {
        if ps != is {
            return Err(format!(
                "active live GPU job mismatch for shot '{}' (prompt_id='{}'): active steps {} != requested steps {}; {RESUME_ACTION_HINT}",
                prev.shot_id, prev.prompt_id, ps, is
            ));
        }
    }
    if let (Some(pw), Some(iw)) = (prev.width, incoming.width) {
        if pw != iw {
            return Err(format!(
                "active live GPU job mismatch for shot '{}' (prompt_id='{}'): active width {} != requested width {}; {RESUME_ACTION_HINT}",
                prev.shot_id, prev.prompt_id, pw, iw
            ));
        }
    }
    if let (Some(ph), Some(ih)) = (prev.height, incoming.height) {
        if ph != ih {
            return Err(format!(
                "active live GPU job mismatch for shot '{}' (prompt_id='{}'): active height {} != requested height {}; {RESUME_ACTION_HINT}",
                prev.shot_id, prev.prompt_id, ph, ih
            ));
        }
    }
    if let (Some(pf), Some(inf)) = (prev.frames, incoming.frames) {
        if pf != inf {
            return Err(format!(
                "active live GPU job mismatch for shot '{}' (prompt_id='{}'): active frames {} != requested frames {}; {RESUME_ACTION_HINT}",
                prev.shot_id, prev.prompt_id, pf, inf
            ));
        }
    }
    if !prev.role_inputs.is_empty() {
        let prev_pairs: Vec<(&str, &str)> = prev
            .role_inputs
            .iter()
            .map(|r| (r.role.as_str(), r.sha256.as_str()))
            .collect();
        let inc_pairs: Vec<(&str, &str)> = incoming
            .role_inputs
            .iter()
            .map(|r| (r.role.as_str(), r.sha256.as_str()))
            .collect();
        if prev_pairs != inc_pairs {
            return Err(format!(
                "active live GPU job mismatch for shot '{}' (prompt_id='{}'): active role-bound inputs differ from requested inputs; {RESUME_ACTION_HINT}",
                prev.shot_id, prev.prompt_id
            ));
        }
    } else if !prev.inputs.is_empty() || !incoming.input_sha256s.is_empty() {
        // Legacy live_gpu_active.json without role_inputs: compare input sha256 list
        let prev_shas: Vec<&str> = prev.inputs.iter().map(|f| f.sha256.as_str()).collect();
        let inc_shas: Vec<&str> = incoming.input_sha256s.iter().map(String::as_str).collect();
        if prev_shas != inc_shas {
            return Err(format!(
                "active live GPU job mismatch for shot '{}' (prompt_id='{}'): active input sha256 list differs from requested inputs; {RESUME_ACTION_HINT}",
                prev.shot_id, prev.prompt_id
            ));
        }
    }
    Ok(())
}

/// Classified presence result from [`check_server_still_knows_job`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ServerJobPresence {
    /// Server explicitly listed `prompt_id` in `/queue` or `/history`.
    ConfirmedPresent,
    /// Server `/queue` lacked standard queue fields so presence cannot be disproved.
    IndeterminatePresent,
    /// Valid `/queue` (checked FIRST) and valid `/history` (checked SECOND) both confirmed absent.
    ConfirmedAbsent,
}

/// P0-A (`f2` + `g1`): Fail-closed check whether the server still knows about `active.prompt_id`.
/// Queries `GET /queue` FIRST and `GET /history/{id}` SECOND because ComfyUI transitions a prompt
/// from `queue_running` to `history` under a single server lock, eliminating the completion race
/// window (`g1`). NEVER maps `/queue` or `/history` lookup errors to `ConfirmedAbsent`!
pub(crate) fn check_server_still_knows_job(
    active: &LiveGpuActiveJob,
    approved_endpoint: &str,
    timeouts: LiveGpuTimeouts,
    cancel: &AtomicBool,
) -> Result<ServerJobPresence, String> {
    validate_approved_live_endpoint(&active.endpoint, approved_endpoint).map_err(|e| {
        format!(
            "fail-closed: active live GPU job '{}' targets unapproved/different endpoint '{}' ({e}); refusing duplicate submission",
            active.prompt_id, active.endpoint
        )
    })?;
    let queue = LiveComfyAdapter::get_queue(
        &active.endpoint,
        approved_endpoint,
        timeouts,
        cancel,
    )
    .map_err(|e| {
        format!(
            "fail-closed: cannot verify active live GPU job '{}' because GET /queue failed ({e}); keeping {LIVE_GPU_ACTIVE_REL_PATH} and refusing duplicate submission",
            active.prompt_id
        )
    })?;
    if !queue.has_queue_fields {
        return Ok(ServerJobPresence::IndeterminatePresent);
    }
    if queue.contains(&active.prompt_id) {
        return Ok(ServerJobPresence::ConfirmedPresent);
    }
    let hist = LiveComfyAdapter::get_history_once(
        &active.endpoint,
        approved_endpoint,
        &active.prompt_id,
        timeouts,
        cancel,
    )
    .map_err(|e| {
        format!(
            "fail-closed: cannot verify active live GPU job '{}' because GET /history failed ({e}); keeping {LIVE_GPU_ACTIVE_REL_PATH} and refusing duplicate submission",
            active.prompt_id
        )
    })?;
    match hist {
        Some(_) => Ok(ServerJobPresence::ConfirmedPresent),
        None => Ok(ServerJobPresence::ConfirmedAbsent),
    }
}

/// Structured result returned by [`cancel_active_live_gpu_job`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveGpuCancelReport {
    pub had_active_job: bool,
    pub prompt_id: Option<String>,
    pub outcome: Option<LiveCancelOutcome>,
    #[serde(default)]
    pub active_record_cleared: bool,
}

/// Cancels any active live GPU job recorded in `work/live_gpu_active.json` using targeted
/// `/queue` delete (when pending) or `/interrupt {"prompt_id": ...}` (ONLY when our `prompt_id`
/// is running), then clears `work/live_gpu_active.json` ONLY when the server confirms removal.
pub fn cancel_active_live_gpu_job(
    workspace_dir: &Path,
    approved_endpoint: &str,
    timeouts: LiveGpuTimeouts,
) -> Result<LiveGpuCancelReport, String> {
    let Some(active) = read_active_live_gpu_job(workspace_dir)? else {
        return Ok(LiveGpuCancelReport {
            had_active_job: false,
            prompt_id: None,
            outcome: None,
            active_record_cleared: false,
        });
    };
    let effective_approved = resolve_live_gpu_endpoint(approved_endpoint, approved_endpoint)
        .map_err(|e| e.to_string())?;
    let (outcome, confirmed_gone) = if active.is_submission_confirmed() {
        LiveComfyAdapter::cancel_prompt_and_verify_cleared(
            &active.endpoint,
            &effective_approved,
            &active.prompt_id,
            timeouts,
        )
        .map_err(|e| e.to_string())?
    } else {
        LiveComfyAdapter::cancel_prompt_after_inflight_post(
            &active.endpoint,
            &effective_approved,
            &active.prompt_id,
            timeouts,
        )
        .map_err(|e| e.to_string())?
    };
    if confirmed_gone {
        clear_active_live_gpu_job(workspace_dir);
    }
    Ok(LiveGpuCancelReport {
        had_active_job: true,
        prompt_id: Some(active.prompt_id),
        outcome: Some(outcome),
        active_record_cleared: confirmed_gone,
    })
}
