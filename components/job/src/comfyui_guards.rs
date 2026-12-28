//! Pre-flight safety guards, endpoint allow-list, single-use opt-in tickets, and media
//! verification for live ComfyUI GPU submissions.

use crate::cluster::ResolvedEndpoint;
use crate::crypto::{sha256_hex, uuid_v5, VCUE_JOB_NAMESPACE};
use crate::http::ParsedUrl;
use crate::media::probe_media_bytes;
use crate::models::{ModelCatalog, ModelStage, MODELS_V1_FILENAME};
use crate::queue::JobRequest;
use crate::{JobError, JobResult};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use vcue_model::{
    load_json, save_json_atomic, validate_live_gpu_target, ComputeClusterConfig, GpuRole,
    QualityTier,
};

/// Single production-approved loopback ComfyUI endpoint (`http://127.0.0.1:18191`).
pub const DEFAULT_APPROVED_COMFYUI_ENDPOINT: &str = "http://127.0.0.1:18191";

/// Production-approved local ComfyUI port.
pub const APPROVED_COMFYUI_PORT: u16 = 18191;

/// Hard upper bound on a single HTTP response body downloaded from ComfyUI (512 MiB).
pub const MAX_LIVE_GPU_DOWNLOAD_BYTES: usize = 512 * 1024 * 1024;

/// Default maximum wait time for a long-running live GPU render (30 minutes).
pub const DEFAULT_LIVE_GPU_MAX_WAIT_SECS: u64 = 1800;

/// Environment variable overriding `LiveGpuTimeouts.max_wait` (in seconds).
pub const ENV_VCUE_LIVE_GPU_MAX_WAIT_SECS: &str = "VCUE_LIVE_GPU_MAX_WAIT_SECS";

/// Standard ComfyUI API node `class_type` allow-list used by VCUE workflows and strict test servers.
pub const STANDARD_COMFYUI_NODES: &[&str] = &[
    "CheckpointLoaderSimple",
    "CLIPTextEncode",
    "EmptyLatentImage",
    "KSampler",
    "VAEDecode",
    "SaveImage",
    "SaveVideo",
    "CreateVideo",
    "LoadImage",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpectedMediaKind {
    Mp4,
    Png,
    Wav,
}

impl ExpectedMediaKind {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Png => "png",
            Self::Wav => "wav",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveGpuTimeouts {
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
    pub poll_interval: Duration,
    pub max_wait: Duration,
}

impl Default for LiveGpuTimeouts {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(5),
            read_timeout: Duration::from_secs(30),
            poll_interval: Duration::from_millis(250),
            max_wait: Duration::from_secs(DEFAULT_LIVE_GPU_MAX_WAIT_SECS),
        }
    }
}

impl LiveGpuTimeouts {
    /// Builds default timeouts, honoring `VCUE_LIVE_GPU_MAX_WAIT_SECS` (clamped to `1..=86400`).
    pub fn from_env() -> Self {
        let mut t = Self::default();
        if let Ok(raw) = std::env::var(ENV_VCUE_LIVE_GPU_MAX_WAIT_SECS) {
            if let Ok(secs) = raw.trim().parse::<u64>() {
                t.max_wait = Duration::from_secs(secs.clamp(1, 86_400));
            }
        }
        t
    }
}

fn default_consumed_flag() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

fn next_ticket_id(episode_id: &str, shot_id: &str, stage: ModelStage, tier: QualityTier) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let seq = COUNTER.fetch_add(1, Ordering::SeqCst);
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    uuid_v5(
        &VCUE_JOB_NAMESPACE,
        format!(
            "vcue_ticket:{episode_id}:{shot_id}:{}:{}:{pid}:{nanos}:{seq}",
            stage.as_str(),
            tier.as_str()
        )
        .as_bytes(),
    )
}

/// Single-use explicit opt-in ticket bound to `(shot_id, stage, tier)` and `ticket_id`.
/// Required to authorize a live GPU submission through `JobManager::submit_all`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveGpuOptInTicket {
    pub ticket_id: String,
    pub shot_id: String,
    pub stage: ModelStage,
    pub tier: QualityTier,
    pub approved_endpoint: String,
    pub allow_live_gpu: bool,
    pub explicit_user_confirmed: bool,
    pub episode_or_chapter_id: String,
    pub project_title: String,
    pub single_job_tag: String,
    #[serde(skip, default = "default_consumed_flag")]
    consumed: Arc<AtomicBool>,
}

impl PartialEq for LiveGpuOptInTicket {
    fn eq(&self, other: &Self) -> bool {
        self.ticket_id == other.ticket_id
            && self.shot_id == other.shot_id
            && self.stage == other.stage
            && self.tier == other.tier
            && self.approved_endpoint == other.approved_endpoint
            && self.allow_live_gpu == other.allow_live_gpu
            && self.explicit_user_confirmed == other.explicit_user_confirmed
            && self.episode_or_chapter_id == other.episode_or_chapter_id
            && self.project_title == other.project_title
            && self.single_job_tag == other.single_job_tag
    }
}

impl Eq for LiveGpuOptInTicket {}

impl LiveGpuOptInTicket {
    /// Creates a single-use opt-in ticket bound to `(shot_id, VideoShot, Draft)` by default.
    pub fn new(
        episode_or_chapter_id: impl Into<String>,
        project_title: impl Into<String>,
        shot_id: impl Into<String>,
    ) -> Self {
        Self::for_shot(
            episode_or_chapter_id,
            project_title,
            shot_id,
            ModelStage::VideoShot,
            QualityTier::Draft,
        )
    }

    /// Creates a single-use opt-in ticket bound to `(shot_id, stage, tier)` with a unique `ticket_id`.
    pub fn for_shot(
        episode_or_chapter_id: impl Into<String>,
        project_title: impl Into<String>,
        shot_id: impl Into<String>,
        stage: ModelStage,
        tier: QualityTier,
    ) -> Self {
        let ep = episode_or_chapter_id.into();
        let title = project_title.into();
        let shot = shot_id.into();
        let ticket_id = next_ticket_id(&ep, &shot, stage, tier);
        let single_job_tag = format!("{shot}:{}:{}", stage.as_str(), tier.as_str());
        Self {
            ticket_id,
            shot_id: shot,
            stage,
            tier,
            approved_endpoint: DEFAULT_APPROVED_COMFYUI_ENDPOINT.to_string(),
            allow_live_gpu: false,
            explicit_user_confirmed: false,
            episode_or_chapter_id: ep,
            project_title: title,
            single_job_tag,
            consumed: default_consumed_flag(),
        }
    }

    pub fn with_ticket_id(mut self, ticket_id: impl Into<String>) -> Self {
        self.ticket_id = ticket_id.into();
        self
    }

    pub fn is_consumed(&self) -> bool {
        self.consumed.load(Ordering::SeqCst)
    }

    /// Atomically marks this ticket consumed in memory AND persists `ticket_id` into
    /// `<workspace_root>/work/consumed_tickets.json`. Refuses reuse across calls/managers.
    pub fn consume_once(&self, workspace_root: &Path) -> JobResult<()> {
        if self.ticket_id.trim().is_empty() {
            return Err(JobError::ServerRefused(
                "live GPU opt-in ticket requires non-empty ticket_id".into(),
            ));
        }
        if self.consumed.swap(true, Ordering::SeqCst) {
            return Err(JobError::ServerRefused(format!(
                "single-use live GPU ticket '{}' was already consumed",
                self.ticket_id
            )));
        }
        if let Err(err) = persist_consumed_ticket(workspace_root, &self.ticket_id) {
            return Err(err);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ConsumedTicketsFile {
    consumed_ids: BTreeSet<String>,
}

fn ticket_mutex() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn persist_consumed_ticket(workspace_root: &Path, ticket_id: &str) -> JobResult<()> {
    let _guard = ticket_mutex()
        .lock()
        .map_err(|_| JobError::Task("ticket consumption mutex poisoned".into()))?;
    let work_dir = workspace_root.join("work");
    fs::create_dir_all(&work_dir).map_err(|source| JobError::Io {
        path: work_dir.display().to_string(),
        source,
    })?;
    let lock_path = work_dir.join(".vcue_tickets.lock");
    let _flock = acquire_blocking_file_lock(&lock_path)?;
    let path = work_dir.join("consumed_tickets.json");
    let mut store = if path.is_file() {
        load_json::<ConsumedTicketsFile>(&path).unwrap_or_default()
    } else {
        ConsumedTicketsFile::default()
    };
    if !store.consumed_ids.insert(ticket_id.to_string()) {
        return Err(JobError::ServerRefused(format!(
            "single-use live GPU ticket '{}' was already consumed on disk",
            ticket_id
        )));
    }
    save_json_atomic(&path, &store).map_err(JobError::Model)?;
    Ok(())
}

#[cfg(unix)]
mod unix_flock {
    use std::fs::File;
    use std::os::unix::io::AsRawFd;

    extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }

    const LOCK_EX: i32 = 2;
    const LOCK_UN: i32 = 8;

    pub struct BlockingFileLock(File);

    impl BlockingFileLock {
        pub fn acquire(file: File) -> std::io::Result<Self> {
            let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX) };
            if rc != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(Self(file))
        }
    }

    impl Drop for BlockingFileLock {
        fn drop(&mut self) {
            let _ = unsafe { flock(self.0.as_raw_fd(), LOCK_UN) };
        }
    }
}

#[cfg(unix)]
fn acquire_blocking_file_lock(path: &Path) -> JobResult<unix_flock::BlockingFileLock> {
    let f = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(path)
        .map_err(|source| JobError::Io {
            path: path.display().to_string(),
            source,
        })?;
    unix_flock::BlockingFileLock::acquire(f).map_err(|source| JobError::Io {
        path: path.display().to_string(),
        source,
    })
}

#[cfg(not(unix))]
fn acquire_blocking_file_lock(_path: &Path) -> JobResult<()> {
    Ok(())
}

/// Pure-Rust verified container metadata + SHA-256 digest for a downloaded ComfyUI artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifiedMediaOutput {
    pub format: String,
    pub width: u32,
    pub height: u32,
    pub frames: u32,
    pub sha256: String,
    pub byte_len: usize,
}

/// Returns `true` if `value` references the permanently protected `gen_08` episode.
pub fn is_forbidden_episode_str(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.contains("gen_08") || lower.contains("gen08") || lower.contains("gen-08")
}

/// Canonicalizes `path` (or its nearest existing ancestor when the leaf does not exist yet)
/// so symlinks pointing into a protected `gen_08` directory can never evade inspection.
pub fn canonicalize_path_best_effort(path: &Path) -> Option<PathBuf> {
    if let Ok(canon) = fs::canonicalize(path) {
        return Some(canon);
    }
    let mut tail = Vec::new();
    let mut cur = path;
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            tail.push(name.to_os_string());
        }
        if parent.as_os_str().is_empty() {
            break;
        }
        if let Ok(mut canon) = fs::canonicalize(parent) {
            for part in tail.into_iter().rev() {
                canon.push(part);
            }
            return Some(canon);
        }
        cur = parent;
    }
    None
}

/// Permanently refuses `gen_08` in episode/chapter id, project title, workspace/input paths
/// (checking BOTH verbatim AND canonicalized symlink target paths), or extra tags.
pub fn validate_no_forbidden_episode(
    episode_or_chapter_id: &str,
    project_title: &str,
    paths: &[&Path],
    extra_tags: &[&str],
) -> JobResult<()> {
    let check = |label: &str, value: &str| -> JobResult<()> {
        if is_forbidden_episode_str(value) {
            return Err(JobError::ServerRefused(format!(
                "forbidden protected episode 'gen_08' in {label} '{value}'"
            )));
        }
        Ok(())
    };
    check("episode/chapter id", episode_or_chapter_id)?;
    check("project title", project_title)?;
    for path in paths {
        let orig = path.to_string_lossy();
        check("path", &orig)?;
        if let Some(canon) = canonicalize_path_best_effort(path) {
            let canon_s = canon.to_string_lossy();
            check("canonical path", &canon_s)?;
        }
    }
    for tag in extra_tags {
        check("target", tag)?;
    }
    Ok(())
}

/// Re-scans a final serialized JSON workflow payload immediately before `POST /prompt`
/// to reject any `gen_08` / `gen08` / `gen-08` substring.
pub fn validate_payload_no_forbidden_episode(serialized_json: &str) -> JobResult<()> {
    if is_forbidden_episode_str(serialized_json) {
        return Err(JobError::ServerRefused(
            "forbidden protected episode 'gen_08' detected in final serialized ComfyUI workflow payload"
                .to_string(),
        ));
    }
    Ok(())
}

/// Fail-closed reserved GPU validator delegating directly to `vcue_model::validate_live_gpu_target`.
/// Refuses:
/// - `GpuRole::ReservedLlm` and built-in `reserved-llm:gpu7`
/// - ANY live target when neither `VCUE_RESERVED_GPUS` nor `~/.config/vcue/gpu_policy.json`
///   (`$VCUE_GPU_POLICY_PATH`) is configured (fail-closed)
/// - Any target listed in the configured reserved GPU policy (case-insensitive).
pub fn validate_no_reserved_gpu(
    node_id: &str,
    gpu_index: u32,
    gpu_key: &str,
    role: GpuRole,
) -> JobResult<()> {
    validate_live_gpu_target(node_id, gpu_index, gpu_key, role).map_err(JobError::ServerRefused)
}

/// Strictly parses a single loopback ComfyUI endpoint URL (`http://127.0.0.1:<port>`).
/// Rejects `0.0.0.0`, `localhost`, wildcards, IPv6, remote hosts, `https://`, userinfo,
/// query strings, fragments, and sub-paths BEFORE any socket is opened.
fn parse_strict_loopback_http_endpoint(raw: &str, label: &str) -> JobResult<ParsedUrl> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(JobError::ServerRefused(format!(
            "{label} endpoint must not be empty"
        )));
    }
    if trimmed.contains(['*', '@', '?', '#']) {
        return Err(JobError::ServerRefused(format!(
            "{label} endpoint '{raw}' contains forbidden wildcard/userinfo/query/fragment"
        )));
    }
    let rest = trimmed.strip_prefix("http://").ok_or_else(|| {
        JobError::ServerRefused(format!(
            "{label} endpoint '{raw}' must use http://127.0.0.1:<port>"
        ))
    })?;
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    if authority.contains('/') {
        return Err(JobError::ServerRefused(format!(
            "{label} endpoint '{raw}' must not have path segments"
        )));
    }
    let (host, port_str) = authority.rsplit_once(':').ok_or_else(|| {
        JobError::ServerRefused(format!(
            "{label} endpoint '{raw}' must include explicit numeric port"
        ))
    })?;
    if host != "127.0.0.1" {
        return Err(JobError::ServerRefused(format!(
            "{label} endpoint '{raw}' refused: host '{host}' is not exact loopback 127.0.0.1"
        )));
    }
    let port: u16 = port_str.parse().map_err(|_| {
        JobError::ServerRefused(format!(
            "{label} endpoint '{raw}' has invalid port '{port_str}'"
        ))
    })?;
    if port == 0 {
        return Err(JobError::ServerRefused(format!(
            "{label} endpoint '{raw}' refused: port 0 forbidden"
        )));
    }
    Ok(ParsedUrl {
        host: host.to_string(),
        port,
        base_path: String::new(),
    })
}

/// Production-strict endpoint validator: ONLY permits exact `http://127.0.0.1:18191`, rejecting
/// every other port (including SSH tunnels or alternate local ports) regardless of `approved_endpoint`.
pub fn validate_approved_live_endpoint_strict(
    endpoint_url: &str,
    approved_endpoint: &str,
) -> JobResult<ParsedUrl> {
    let approved = parse_strict_loopback_http_endpoint(approved_endpoint, "approved")?;
    let target = parse_strict_loopback_http_endpoint(endpoint_url, "target")?;
    if approved.port != APPROVED_COMFYUI_PORT || target.port != APPROVED_COMFYUI_PORT {
        return Err(JobError::ServerRefused(format!(
            "unapproved live GPU endpoint '{endpoint_url}': production mode ONLY permits '{DEFAULT_APPROVED_COMFYUI_ENDPOINT}'"
        )));
    }
    Ok(target)
}

/// Validates live GPU endpoint before any socket open:
/// - Production builds (`not(any(test, feature = "test-loopback"))`): ONLY exact `http://127.0.0.1:18191`.
/// - Test builds (`any(test, feature = "test-loopback")`): exact `http://127.0.0.1:<port>` matching `approved_endpoint`.
pub fn validate_approved_live_endpoint(
    endpoint_url: &str,
    approved_endpoint: &str,
) -> JobResult<ParsedUrl> {
    #[cfg(not(any(test, feature = "test-loopback")))]
    {
        validate_approved_live_endpoint_strict(endpoint_url, approved_endpoint)
    }
    #[cfg(any(test, feature = "test-loopback"))]
    {
        let approved = parse_strict_loopback_http_endpoint(approved_endpoint, "approved")?;
        let target = parse_strict_loopback_http_endpoint(endpoint_url, "target")?;
        if target.host != approved.host || target.port != approved.port {
            return Err(JobError::ServerRefused(format!(
                "unapproved live GPU endpoint '{endpoint_url}': only 'http://{}:{}' is permitted",
                approved.host, approved.port
            )));
        }
        Ok(target)
    }
}

fn expected_want_kind(stage: ModelStage) -> &'static str {
    match stage {
        ModelStage::VideoShot | ModelStage::VideoRepairBridge => "video",
        ModelStage::CharacterSheet4View | ModelStage::ShotKeyframe => "still",
        ModelStage::TtsVoice | ModelStage::BgmMusic | ModelStage::AudioPrefilter => "audio",
    }
}

/// Validates a single-use [`LiveGpuOptInTicket`] bound to `(shot_id, stage, tier)` against
/// all safety rules for `JobManager::submit_all`.
pub fn validate_live_gpu_opt_in_ticket(
    ticket: &LiveGpuOptInTicket,
    endpoint: &ResolvedEndpoint,
    requests: &[JobRequest],
    workspace_root: &Path,
) -> JobResult<ParsedUrl> {
    validate_no_reserved_gpu(
        &endpoint.node_id,
        endpoint.gpu_index,
        &endpoint.gpu_key,
        endpoint.role,
    )?;
    let mut tags: Vec<&str> = requests.iter().map(|r| r.want.segment_id.as_str()).collect();
    tags.push(ticket.shot_id.as_str());
    tags.push(ticket.single_job_tag.as_str());
    validate_no_forbidden_episode(
        &ticket.episode_or_chapter_id,
        &ticket.project_title,
        &[workspace_root],
        &tags,
    )?;
    if !ticket.allow_live_gpu {
        return Err(JobError::ServerRefused(
            "live GPU submission blocked: ticket allow_live_gpu=false".into(),
        ));
    }
    if !ticket.explicit_user_confirmed {
        return Err(JobError::ServerRefused(
            "live GPU submission blocked: explicit single-click user confirmation required".into(),
        ));
    }
    if ticket.ticket_id.trim().is_empty() || ticket.shot_id.trim().is_empty() {
        return Err(JobError::ServerRefused(
            "live GPU opt-in ticket requires non-empty ticket_id and shot_id".into(),
        ));
    }
    if ticket.is_consumed() {
        return Err(JobError::ServerRefused(format!(
            "single-use live GPU ticket '{}' was already consumed",
            ticket.ticket_id
        )));
    }
    if requests.len() != 1 {
        return Err(JobError::ServerRefused(format!(
            "live GPU submission requires strictly 1 job at a time (got {}; batch forbidden)",
            requests.len()
        )));
    }
    let req = &requests[0];
    if req.max_tries > 1 {
        return Err(JobError::ServerRefused(
            "live GPU submission forbids automatic retries (max_tries must be 1)".into(),
        ));
    }
    if req.want.segment_id != ticket.shot_id {
        return Err(JobError::ServerRefused(format!(
            "live GPU ticket bound to shot '{}' refused request for '{}'",
            ticket.shot_id, req.want.segment_id
        )));
    }
    let expected_kind = expected_want_kind(ticket.stage);
    if !req.want.kind.eq_ignore_ascii_case(expected_kind) {
        return Err(JobError::ServerRefused(format!(
            "live GPU ticket bound to stage '{}' (kind '{}') refused kind '{}'",
            ticket.stage, expected_kind, req.want.kind
        )));
    }
    if !req.want.mode.eq_ignore_ascii_case(ticket.tier.as_str()) {
        return Err(JobError::ServerRefused(format!(
            "live GPU ticket bound to tier '{}' refused mode '{}'",
            ticket.tier.as_str(),
            req.want.mode
        )));
    }
    let payload_str = serde_json::to_string(&req.workflow)?;
    validate_payload_no_forbidden_episode(&payload_str)?;
    check_workspace_catalog_and_cluster(workspace_root, &endpoint.node_id, endpoint.gpu_index)?;
    validate_approved_live_endpoint(&endpoint.url, &ticket.approved_endpoint)
}

pub fn check_workspace_catalog_and_cluster(
    workspace_root: &Path,
    node_id: &str,
    gpu_index: u32,
) -> JobResult<()> {
    let models_path = workspace_root.join(MODELS_V1_FILENAME);
    if models_path.is_file() {
        let catalog = ModelCatalog::load(&models_path).map_err(|e| {
            JobError::ServerRefused(format!("failed to load {}: {e}", models_path.display()))
        })?;
        if !catalog.allow_live_gpu {
            return Err(JobError::ServerRefused(format!(
                "live GPU submission blocked: {} has allow_live_gpu=false",
                models_path.display()
            )));
        }
    }
    let cluster_path = workspace_root.join("vcue_cluster.json");
    if cluster_path.is_file() {
        let cluster: ComputeClusterConfig = load_json(&cluster_path).map_err(|e| {
            JobError::ServerRefused(format!("invalid {}: {e}", cluster_path.display()))
        })?;
        if cluster.is_forbidden_gpu(node_id, gpu_index) {
            return Err(JobError::ServerRefused(format!(
                "forbidden GPU '{node_id}:gpu{gpu_index}' blocked by {}",
                cluster_path.display()
            )));
        }
    }
    Ok(())
}

/// Validates downloaded media bytes (MP4/PNG/WAV) for non-emptiness, strict container/magic
/// integrity, and computes their SHA-256 digest.
pub fn validate_downloaded_media(
    bytes: &[u8],
    expected: ExpectedMediaKind,
) -> JobResult<VerifiedMediaOutput> {
    if bytes.is_empty() {
        return Err(JobError::OutputVerification(
            "downloaded media payload is empty (0 bytes)".to_string(),
        ));
    }
    let sha256 = sha256_hex(bytes);
    match expected {
        ExpectedMediaKind::Mp4 => {
            if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
                return Err(JobError::OutputVerification(
                    "invalid MP4 payload: missing ISO-BMFF ftyp header".to_string(),
                ));
            }
            let meta = probe_media_bytes(bytes)?;
            if meta.format != "mp4" || meta.width == 0 || meta.height == 0 || meta.frames == 0 {
                return Err(JobError::OutputVerification(
                    "corrupt MP4 container metadata".to_string(),
                ));
            }
            Ok(VerifiedMediaOutput {
                format: "mp4".to_string(),
                width: meta.width,
                height: meta.height,
                frames: meta.frames,
                sha256,
                byte_len: bytes.len(),
            })
        }
        ExpectedMediaKind::Png => {
            if bytes.len() < 33 || &bytes[0..8] != b"\x89PNG\r\n\x1a\n" {
                return Err(JobError::OutputVerification(
                    "invalid PNG payload: missing PNG signature".to_string(),
                ));
            }
            let meta = probe_media_bytes(bytes)?;
            if meta.format != "png"
                || meta.width == 0
                || meta.height == 0
                || !png_has_valid_iend(bytes)
            {
                return Err(JobError::OutputVerification(
                    "invalid PNG payload: corrupt IHDR or missing IEND chunk".to_string(),
                ));
            }
            Ok(VerifiedMediaOutput {
                format: "png".to_string(),
                width: meta.width,
                height: meta.height,
                frames: 1,
                sha256,
                byte_len: bytes.len(),
            })
        }
        ExpectedMediaKind::Wav => {
            validate_wav_bytes(bytes)?;
            Ok(VerifiedMediaOutput {
                format: "wav".to_string(),
                width: 0,
                height: 0,
                frames: 0,
                sha256,
                byte_len: bytes.len(),
            })
        }
    }
}

fn png_has_valid_iend(bytes: &[u8]) -> bool {
    let mut off = 8usize;
    while off + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
            as usize;
        let tag = &bytes[off + 4..off + 8];
        let Some(end) = off.checked_add(12).and_then(|v| v.checked_add(len)) else {
            return false;
        };
        if end > bytes.len() {
            return false;
        }
        if tag == b"IEND" && len == 0 {
            return true;
        }
        off = end;
    }
    false
}

fn validate_wav_bytes(bytes: &[u8]) -> JobResult<()> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(JobError::OutputVerification(
            "invalid WAV: missing RIFF/WAVE header".to_string(),
        ));
    }
    let (mut off, mut has_fmt, mut has_data) = (12usize, false, false);
    while off + 8 <= bytes.len() {
        let tag = &bytes[off..off + 4];
        let size = u32::from_le_bytes([
            bytes[off + 4],
            bytes[off + 5],
            bytes[off + 6],
            bytes[off + 7],
        ]) as usize;
        let Some(end) = off.checked_add(8).and_then(|v| v.checked_add(size)) else {
            return Err(JobError::OutputVerification(
                "corrupt WAV: chunk size overflow".to_string(),
            ));
        };
        if end > bytes.len() {
            return Err(JobError::OutputVerification(
                "truncated WAV: chunk exceeds buffer".to_string(),
            ));
        }
        if tag == b"fmt " && size >= 16 {
            has_fmt = true;
        } else if tag == b"data" && size > 0 {
            has_data = true;
        }
        off = end + (size % 2);
    }
    if !has_fmt || !has_data {
        return Err(JobError::OutputVerification(
            "invalid WAV: missing fmt or data chunk".to_string(),
        ));
    }
    Ok(())
}
