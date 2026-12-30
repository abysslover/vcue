//! Pre-flight safety guards, endpoint allow-list, single-use opt-in tickets, and media
//! verification for live ComfyUI GPU submissions.

use crate::cluster::ResolvedEndpoint;
use crate::crypto::{uuid_v5, VCUE_JOB_NAMESPACE};
use crate::http::ParsedUrl;
pub use crate::media::{validate_downloaded_media, ExpectedMediaKind, VerifiedMediaOutput};
use crate::models::{ModelCatalog, ModelStage, MODELS_V1_FILENAME};
use crate::queue::JobRequest;
use crate::{JobError, JobResult};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
#[cfg(unix)]
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use vcue_model::{
    is_blocked_local_18191_url, is_forbidden_local_18191_url,
    load_optional_approved_live_endpoint_from_policy,
    load_optional_approved_local_endpoint_from_policy, load_json, parse_approved_live_endpoint_url,
    save_json_atomic, validate_live_gpu_target, ComputeClusterConfig, GpuRole, QualityTier,
    CANONICAL_LOCAL_18191_ENDPOINT,
};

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
            approved_endpoint: String::new(),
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
/// Refuses `:18191` UNLESS `raw` is exact `"http://127.0.0.1:18191"` AND `gpu_policy.json`
/// explicitly sets `"approved_local_endpoint": "http://127.0.0.1:18191"`.
/// Unconditionally rejects all non-canonical `:18191` aliases (`localhost`, `0.0.0.0`, IPv6,
/// `127.0.0.2`, paths), wildcards, remote hosts, `https://`, userinfo, query strings, fragments,
/// and sub-paths BEFORE any socket is opened.
fn parse_strict_loopback_http_endpoint(raw: &str, label: &str) -> JobResult<ParsedUrl> {
    if is_forbidden_local_18191_url(raw) {
        if raw == CANONICAL_LOCAL_18191_ENDPOINT
            && !is_blocked_local_18191_url(raw).map_err(JobError::ServerRefused)?
        {
            return Ok(ParsedUrl {
                host: "127.0.0.1".to_string(),
                port: 18191,
                base_path: String::new(),
            });
        }
        return Err(JobError::ServerRefused(format!(
            "{label} endpoint '{raw}' refused: local port 18191 is blocked unless gpu_policy.json sets approved_local_endpoint='{CANONICAL_LOCAL_18191_ENDPOINT}'"
        )));
    }
    let normalized = parse_approved_live_endpoint_url(raw)
        .map_err(|e| JobError::ServerRefused(format!("{label}: {e}")))?;
    let port: u16 = normalized
        .strip_prefix("http://127.0.0.1:")
        .and_then(|p| p.parse().ok())
        .ok_or_else(|| {
            JobError::ServerRefused(format!("{label} endpoint '{raw}' failed port parse"))
        })?;
    Ok(ParsedUrl {
        host: "127.0.0.1".to_string(),
        port,
        base_path: String::new(),
    })
}

/// Production-strict endpoint validator:
/// - Validates BOTH `approved_endpoint` (never `:18191`) and `approved_local_endpoint` (exact
///   `"http://127.0.0.1:18191"` only) in `gpu_policy.json` fail-closed.
/// - Permits `endpoint_url == approved_endpoint` ONLY if it matches either the configured
///   `approved_endpoint` OR (for exact `"http://127.0.0.1:18191"`) `approved_local_endpoint`.
pub fn validate_approved_live_endpoint_strict(
    endpoint_url: &str,
    approved_endpoint: &str,
) -> JobResult<ParsedUrl> {
    let policy_ep_opt =
        load_optional_approved_live_endpoint_from_policy().map_err(JobError::ServerRefused)?;
    let policy_local_opt =
        load_optional_approved_local_endpoint_from_policy().map_err(JobError::ServerRefused)?;
    if policy_ep_opt.is_none() && policy_local_opt.is_none() {
        return Err(JobError::ServerRefused(
            "fail-closed: gpu_policy.json missing required 'approved_endpoint' (or 'approved_local_endpoint')"
                .to_string(),
        ));
    }
    let approved = parse_strict_loopback_http_endpoint(approved_endpoint, "approved")?;
    let target = parse_strict_loopback_http_endpoint(endpoint_url, "target")?;
    if target.port != approved.port {
        return Err(JobError::ServerRefused(format!(
            "unapproved live GPU endpoint '{endpoint_url}': does not match approved '{approved_endpoint}'"
        )));
    }
    if target.port == 18191 {
        if policy_local_opt.as_deref() == Some(CANONICAL_LOCAL_18191_ENDPOINT)
            && endpoint_url == CANONICAL_LOCAL_18191_ENDPOINT
            && approved_endpoint == CANONICAL_LOCAL_18191_ENDPOINT
        {
            return Ok(target);
        }
        return Err(JobError::ServerRefused(format!(
            "unapproved live GPU endpoint '{endpoint_url}': local port 18191 requires approved_local_endpoint='{CANONICAL_LOCAL_18191_ENDPOINT}'"
        )));
    }
    let Some(policy_ep) = policy_ep_opt else {
        return Err(JobError::ServerRefused(format!(
            "unapproved live GPU endpoint '{endpoint_url}': policy has no approved_endpoint"
        )));
    };
    let policy_parsed = parse_strict_loopback_http_endpoint(&policy_ep, "policy")?;
    if target.port != policy_parsed.port {
        return Err(JobError::ServerRefused(format!(
            "unapproved live GPU endpoint '{endpoint_url}': policy only permits '{policy_ep}'"
        )));
    }
    Ok(target)
}

/// Validates live GPU endpoint before any socket open:
/// - Rejects `:18191` in ALL builds UNLESS exact `"http://127.0.0.1:18191"` is opted in via
///   `gpu_policy.json` `"approved_local_endpoint": "http://127.0.0.1:18191"`.
/// - Production builds (`not(feature = "test-loopback")`): requires exact match against
///   `gpu_policy.json` `"approved_endpoint"` or `"approved_local_endpoint"`.
/// - Dev/test builds (`feature = "test-loopback"`): validates policy file fail-closed; if
///   `approved_endpoint` is configured, non-18191 targets must match it; if omitted, permits
///   `127.0.0.1:<non-18191>` ONLY when `endpoint_url == approved_endpoint`.
pub fn validate_approved_live_endpoint(
    endpoint_url: &str,
    approved_endpoint: &str,
) -> JobResult<ParsedUrl> {
    #[cfg(not(feature = "test-loopback"))]
    {
        validate_approved_live_endpoint_strict(endpoint_url, approved_endpoint)
    }
    #[cfg(feature = "test-loopback")]
    {
        let policy_opt =
            load_optional_approved_live_endpoint_from_policy().map_err(JobError::ServerRefused)?;
        let policy_local_opt =
            load_optional_approved_local_endpoint_from_policy().map_err(JobError::ServerRefused)?;
        let approved = parse_strict_loopback_http_endpoint(approved_endpoint, "approved")?;
        let target = parse_strict_loopback_http_endpoint(endpoint_url, "target")?;
        if target.host != approved.host || target.port != approved.port {
            return Err(JobError::ServerRefused(format!(
                "unapproved live GPU endpoint '{endpoint_url}': only 'http://{}:{}' is permitted",
                approved.host, approved.port
            )));
        }
        if target.port == 18191 {
            if policy_local_opt.as_deref() == Some(CANONICAL_LOCAL_18191_ENDPOINT)
                && endpoint_url == CANONICAL_LOCAL_18191_ENDPOINT
                && approved_endpoint == CANONICAL_LOCAL_18191_ENDPOINT
            {
                return Ok(target);
            }
            return Err(JobError::ServerRefused(format!(
                "unapproved live GPU endpoint '{endpoint_url}': local port 18191 requires approved_local_endpoint='{CANONICAL_LOCAL_18191_ENDPOINT}'"
            )));
        }
        if let Some(policy_ep) = policy_opt {
            let policy_parsed = parse_strict_loopback_http_endpoint(&policy_ep, "policy")?;
            if target.port != policy_parsed.port {
                return Err(JobError::ServerRefused(format!(
                    "unapproved live GPU endpoint '{endpoint_url}': policy only permits '{policy_ep}'"
                )));
            }
        }
        Ok(target)
    }
}

/// Resolves the effective live GPU endpoint for a request (using `gpu_policy.json`
/// `"approved_endpoint"` when caller left endpoints empty, or `"approved_local_endpoint"` when
/// targeting `http://127.0.0.1:18191`).
pub fn resolve_live_gpu_endpoint(
    requested_target: &str,
    requested_approved: &str,
) -> JobResult<String> {
    resolve_live_gpu_endpoint_for_node("", requested_target, requested_approved)
}

fn is_local_node_name(node_id: &str) -> bool {
    let lower = node_id.trim().to_ascii_lowercase();
    lower == "local" || lower == "local_a6000"
}

/// Node-aware live GPU endpoint resolver binding node identity to endpoint port:
/// - `:18191` is permitted ONLY for local nodes (`"local"` / `"local_a6000"`).
/// - Local nodes may ONLY use `:18191` (production always enforces this; `test-loopback`
///   permits ephemeral fake ports only when no policy endpoint matches and port != 28194).
/// - When `requested_target` and `requested_approved` are empty, local nodes resolve from
///   `gpu_policy.json` `"approved_local_endpoint"` (fail-closed if missing) and remote nodes
///   resolve from `"approved_endpoint"`.
pub fn resolve_live_gpu_endpoint_for_node(
    node_id: &str,
    requested_target: &str,
    requested_approved: &str,
) -> JobResult<String> {
    let policy_ep_opt =
        load_optional_approved_live_endpoint_from_policy().map_err(JobError::ServerRefused)?;
    let policy_local_opt =
        load_optional_approved_local_endpoint_from_policy().map_err(JobError::ServerRefused)?;

    let has_node = !node_id.trim().is_empty();
    let is_local = is_local_node_name(node_id);
    let default_ep: Option<&str> = if is_local {
        policy_local_opt.as_deref()
    } else {
        policy_ep_opt.as_deref()
    };

    let eff_target = if !requested_target.trim().is_empty() {
        requested_target
    } else if !requested_approved.trim().is_empty() {
        requested_approved
    } else if let Some(ep) = default_ep {
        ep
    } else if is_local {
        return Err(JobError::ServerRefused(format!(
            "fail-closed: local node '{node_id}' requires gpu_policy.json 'approved_local_endpoint'='{CANONICAL_LOCAL_18191_ENDPOINT}'"
        )));
    } else {
        return Err(JobError::ServerRefused(
            "fail-closed: gpu_policy.json missing required 'approved_endpoint'".to_string(),
        ));
    };

    let eff_approved = if !requested_approved.trim().is_empty() {
        requested_approved
    } else {
        eff_target
    };

    let parsed = validate_approved_live_endpoint(eff_target, eff_approved)?;

    if has_node {
        if parsed.port == 18191 && !is_local {
            return Err(JobError::ServerRefused(format!(
                "fail-closed: local port 18191 is only permitted for local nodes ('local' / 'local_a6000'), refused for node '{node_id}'"
            )));
        }
        if is_local && parsed.port != 18191 {
            #[cfg(not(feature = "test-loopback"))]
            {
                return Err(JobError::ServerRefused(format!(
                    "fail-closed: local node '{node_id}' may only target local port 18191, refused 'http://{}:{}'",
                    parsed.host, parsed.port
                )));
            }
            #[cfg(feature = "test-loopback")]
            {
                let matches_remote_policy = policy_ep_opt
                    .as_deref()
                    .and_then(|ep| parse_strict_loopback_http_endpoint(ep, "policy").ok())
                    .is_some_and(|p| p.port == parsed.port);
                if policy_local_opt.is_some() || matches_remote_policy || parsed.port == 28194 {
                    return Err(JobError::ServerRefused(format!(
                        "fail-closed: local node '{node_id}' may only target local port 18191, refused 'http://{}:{}'",
                        parsed.host, parsed.port
                    )));
                }
            }
        }
    }

    Ok(format!("http://{}:{}", parsed.host, parsed.port))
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
        cluster
            .validate_gpu_allowed(node_id, gpu_index)
            .map_err(JobError::ServerRefused)?;
    }
    Ok(())
}
