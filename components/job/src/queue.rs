//! Crash-safe idempotent job queue & collector bound to a validated GPU endpoint.

use crate::cluster::ResolvedEndpoint;
use crate::comfyui_guards::{
    validate_live_gpu_opt_in_ticket, validate_no_forbidden_episode, LiveGpuOptInTicket,
};
use crate::crypto::{
    attempt_prompt_id, canonical_json, deterministic_take_id, sha256_file, sha256_hex, uuid_v5,
    VCUE_JOB_NAMESPACE,
};
use crate::http::{ComfyClient, HistoryStatus, QueueSnapshot};
use crate::media::verify_output_dims;
use crate::models::{ModelCatalog, MODELS_V1_FILENAME};
use crate::store::{
    JobHistoryEntry, JobOutput, JobRecord, JobSpec, JobState, JobStore, JobWant, TakeRecord,
    SCHEMA_JOB, SCHEMA_JOB_SPEC, SCHEMA_TAKE,
};
use crate::time::now_rfc3339;
use crate::{JobError, JobResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::str::FromStr;
use std::time::{Duration, Instant};
use vcue_model::{is_default_reserved_gpu, validate_live_gpu_target, GpuRole, DEFAULT_RESERVED_GPU_KEY};

pub const DEFAULT_MAX_TRIES: u32 = 2;
const FORBIDDEN_LOCAL_COMFYUI_PORT: u16 = 18191;

/// Returns `true` when `url` targets port `:18191` on any loopback, unspecified, or
/// localhost address (IPv4 `127.0.0.0/8`, `0.0.0.0`, `0`, bracketed IPv6 `[::1]`, `[::]`,
/// IPv4-mapped/compatible IPv6 such as `[::ffff:127.0.0.1]`, `localhost`, `localhost.`,
/// or `*.localhost`).
pub fn is_forbidden_local_comfyui_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return false;
    }

    let after_scheme = if let Some(idx) = trimmed.find("://") {
        let scheme = &trimmed[..idx];
        if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
            &trimmed[idx + 3..]
        } else {
            return false;
        }
    } else {
        trimmed
    };

    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .trim();
    if authority.is_empty() {
        return false;
    }

    let host_port = authority
        .rsplit_once('@')
        .map(|(_, hp)| hp)
        .unwrap_or(authority);

    let (raw_host, port_str) = if let Some(rest) = host_port.strip_prefix('[') {
        let Some((ipv6_host, after_bracket)) = rest.split_once(']') else {
            return false;
        };
        let Some(port_part) = after_bracket.strip_prefix(':') else {
            return false;
        };
        (ipv6_host, port_part)
    } else {
        let Some((h, p)) = host_port.rsplit_once(':') else {
            return false;
        };
        (h, p)
    };

    let Ok(port) = port_str.parse::<u16>() else {
        return false;
    };
    if port != FORBIDDEN_LOCAL_COMFYUI_PORT {
        return false;
    }

    is_local_or_loopback_host(raw_host)
}

fn is_local_or_loopback_host(raw_host: &str) -> bool {
    let host = raw_host.split('%').next().unwrap_or("").trim();
    if host.is_empty() {
        return false;
    }

    let lower = host.to_ascii_lowercase();
    let trimmed_dot = lower.trim_end_matches('.');
    if trimmed_dot == "localhost"
        || trimmed_dot.ends_with(".localhost")
        || trimmed_dot == "0"
    {
        return true;
    }

    if let Ok(ip) = IpAddr::from_str(host) {
        return match ip {
            IpAddr::V4(v4) => v4.is_loopback() || v4.is_unspecified(),
            IpAddr::V6(v6) => {
                v6.is_loopback()
                    || v6.is_unspecified()
                    || v6
                        .to_ipv4_mapped()
                        .map(|v4| v4.is_loopback() || v4.is_unspecified())
                        .unwrap_or(false)
                    || v6
                        .to_ipv4()
                        .map(|v4| v4.is_loopback() || v4.is_unspecified())
                        .unwrap_or(false)
            }
        };
    }

    if let Some(v4) = parse_shorthand_ipv4(&lower) {
        return v4.is_loopback() || v4.is_unspecified();
    }

    false
}

fn parse_shorthand_ipv4(host: &str) -> Option<Ipv4Addr> {
    if let Ok(num) = host.parse::<u32>() {
        return Some(Ipv4Addr::from(num));
    }
    if let Some(hex) = host.strip_prefix("0x") {
        if let Ok(num) = u32::from_str_radix(hex, 16) {
            return Some(Ipv4Addr::from(num));
        }
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() == 2 {
        let a = parts[0].parse::<u8>().ok()?;
        let rest = parts[1].parse::<u32>().ok()?;
        if rest <= 0x00ff_ffff {
            return Some(Ipv4Addr::from(((a as u32) << 24) | rest));
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CrashPoint {
    AfterPlanWrite(usize),
    AfterPostPrompt(usize),
    CollectAfterSaveTakeJson(usize),
}

pub trait CrashHook {
    fn on_point(&mut self, point: CrashPoint) -> JobResult<()>;
}

#[derive(Debug, Default)]
pub struct NoopCrashHook;

impl CrashHook for NoopCrashHook {
    fn on_point(&mut self, _point: CrashPoint) -> JobResult<()> {
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct JobRequest {
    pub want: JobWant,
    pub workflow: Value,
    pub input_sha: Vec<String>,
    pub depends_on: Vec<String>,
    pub max_tries: u32,
}

impl JobRequest {
    pub fn new(want: JobWant, workflow: Value) -> Self {
        Self {
            want,
            workflow,
            input_sha: Vec::new(),
            depends_on: Vec::new(),
            max_tries: DEFAULT_MAX_TRIES,
        }
    }

    pub fn workflow_sha(&self) -> String {
        sha256_hex(canonical_json(&self.workflow).as_bytes())
    }

    pub fn job_id(&self) -> String {
        let mut sorted = self.input_sha.clone();
        sorted.sort();
        let payload = serde_json::json!({
            "frames": self.want.frames,
            "input_sha": sorted,
            "kind": self.want.kind,
            "mode": self.want.mode,
            "seed": self.want.seed,
            "segment_id": self.want.segment_id,
            "size": self.want.size,
            "workflow_sha": self.workflow_sha(),
        });
        uuid_v5(&VCUE_JOB_NAMESPACE, canonical_json(&payload).as_bytes())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmitReport {
    pub planned_new: usize,
    pub submitted: usize,
    pub already_on_server: usize,
    pub waiting_dependencies: usize,
    pub job_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectReport {
    pub collected: usize,
    pub still_running: usize,
    pub lost_and_resubmitted: usize,
    pub retried_after_failure: usize,
    pub failed_permanently: usize,
    pub submitted_unblocked: usize,
    pub skipped_locked: usize,
    pub takes_created: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobListSummary {
    pub total: usize,
    pub planned: usize,
    pub submitted: usize,
    pub done: usize,
    pub failed: usize,
    pub lost: usize,
}

pub fn list_jobs(workspace_dir: impl AsRef<Path>) -> JobResult<JobListSummary> {
    let store = JobStore::new(workspace_dir);
    let jobs = store.list_all_jobs()?;
    let mut summary = JobListSummary {
        total: jobs.len(),
        ..Default::default()
    };
    for j in jobs {
        match j.state {
            JobState::Planned => summary.planned += 1,
            JobState::Submitted => summary.submitted += 1,
            JobState::Done => summary.done += 1,
            JobState::Failed => summary.failed += 1,
            JobState::Lost => summary.lost += 1,
        }
    }
    Ok(summary)
}

#[derive(Debug, Clone)]
pub struct JobManager {
    store: JobStore,
    endpoint: ResolvedEndpoint,
    client: ComfyClient,
    allow_live_gpu: bool,
    live_gpu_ticket: Option<LiveGpuOptInTicket>,
}

impl JobManager {
    pub fn new(workspace_dir: impl AsRef<Path>, endpoint: ResolvedEndpoint) -> JobResult<Self> {
        let client = ComfyClient::new(&endpoint.url, Duration::from_secs(30))?;
        Ok(Self {
            store: JobStore::new(workspace_dir),
            endpoint,
            client,
            allow_live_gpu: false,
            live_gpu_ticket: None,
        })
    }

    /// Opt-in toggle for live GPU submission. Never overrides `127.0.0.1:18191` (without a
    /// validated single-use [`LiveGpuOptInTicket`]), `reserved-llm:gpu7`, `VCUE_RESERVED_GPUS`,
    /// `GpuRole::ReservedLlm`, or a `<store_root>/vcue_models.json` file with `allow_live_gpu=false`.
    pub fn with_allow_live_gpu(mut self, allow: bool) -> Self {
        self.allow_live_gpu = allow;
        self
    }

    /// Attach a single-use opt-in ticket bound to `(shot_id, stage, tier)`.
    pub fn with_single_live_gpu_ticket(mut self, ticket: LiveGpuOptInTicket) -> Self {
        self.live_gpu_ticket = Some(ticket);
        self
    }

    pub fn allow_live_gpu(&self) -> bool {
        self.allow_live_gpu
    }

    pub fn store(&self) -> &JobStore {
        &self.store
    }

    pub fn endpoint(&self) -> &ResolvedEndpoint {
        &self.endpoint
    }

    fn guard_live_submission(&self, requests: &[JobRequest]) -> JobResult<()> {
        if self.live_gpu_ticket.is_none() && is_forbidden_local_comfyui_url(&self.endpoint.url) {
            return Err(JobError::ServerRefused(format!(
                "forbidden local ComfyUI endpoint '{}' (all loopback/local addresses on :18191 are unconditionally blocked without a validated single-use ticket)",
                self.endpoint.url
            )));
        }
        if self.endpoint.role == GpuRole::ReservedLlm
            || is_default_reserved_gpu(&self.endpoint.node_id, self.endpoint.gpu_index)
            || self
                .endpoint
                .gpu_key
                .trim()
                .eq_ignore_ascii_case(DEFAULT_RESERVED_GPU_KEY)
        {
            return Err(JobError::ServerRefused(format!(
                "forbidden reserved GPU endpoint '{}' (reserved-llm:gpu7 / ReservedLlm unconditionally blocked)",
                self.endpoint.gpu_key
            )));
        }
        if !self.allow_live_gpu {
            return Err(JobError::ServerRefused(
                "live GPU submission blocked: allow_live_gpu=false (vcue_models.json guard)"
                    .to_string(),
            ));
        }
        let models_path = self.store.root().join(MODELS_V1_FILENAME);
        if models_path.exists() {
            let catalog = ModelCatalog::load(&models_path).map_err(|e| {
                JobError::ServerRefused(format!(
                    "live GPU submission blocked: failed to validate {} ({e})",
                    models_path.display()
                ))
            })?;
            if !catalog.allow_live_gpu {
                return Err(JobError::ServerRefused(format!(
                    "live GPU submission blocked: {} has allow_live_gpu=false",
                    models_path.display()
                )));
            }
        }
        validate_live_gpu_target(
            &self.endpoint.node_id,
            self.endpoint.gpu_index,
            &self.endpoint.gpu_key,
            self.endpoint.role,
        )
        .map_err(JobError::ServerRefused)?;
        if let Some(ref ticket) = self.live_gpu_ticket {
            validate_live_gpu_opt_in_ticket(ticket, &self.endpoint, requests, self.store.root())?;
            return Ok(());
        }
        let seg_tags: Vec<&str> = requests.iter().map(|r| r.want.segment_id.as_str()).collect();
        validate_no_forbidden_episode("", "", &[self.store.root()], &seg_tags)?;
        Ok(())
    }

    pub fn submit_all(&self, requests: &[JobRequest]) -> JobResult<SubmitReport> {
        let mut hook = NoopCrashHook;
        self.submit_all_with_hook(requests, &mut hook)
    }

    pub fn submit_all_with_hook<H: CrashHook>(
        &self,
        requests: &[JobRequest],
        hook: &mut H,
    ) -> JobResult<SubmitReport> {
        self.guard_live_submission(requests)?;
        if let Some(ref ticket) = self.live_gpu_ticket {
            ticket.consume_once(self.store.root())?;
        }
        self.store.ensure_dirs()?;
        let mut report = SubmitReport::default();

        // Phase 1: pre-assign deterministic UUIDv5 IDs and atomically write ALL planned jobs first.
        for (idx, req) in requests.iter().enumerate() {
            let job_id = req.job_id();
            report.job_ids.push(job_id.clone());
            if !self.store.spec_path(&job_id).exists() {
                let spec = JobSpec {
                    schema: SCHEMA_JOB_SPEC.to_string(),
                    job_id: job_id.clone(),
                    workflow: req.workflow.clone(),
                    workflow_sha: req.workflow_sha(),
                    depends_on: req.depends_on.clone(),
                    max_tries: req.max_tries.max(1),
                };
                self.store.save_spec(&spec)?;
            }
            if !self.store.job_path(&job_id).exists() {
                let rec = JobRecord {
                    schema: SCHEMA_JOB.to_string(),
                    id: job_id,
                    want: req.want.clone(),
                    input_sha: req.input_sha.clone(),
                    target_gpu: self.endpoint.gpu_key.clone(),
                    state: JobState::Planned,
                    tries: 0,
                    history: vec![JobHistoryEntry {
                        at: now_rfc3339(),
                        state: JobState::Planned,
                        note: None,
                    }],
                    output: None,
                    error: None,
                };
                self.store.save_job(&rec)?;
                report.planned_new += 1;
                hook.on_point(CrashPoint::AfterPlanWrite(idx))?;
            }
        }

        // Phase 2: submit stills before videos for THIS manager's GPU only, checking /queue and /history first.
        let mut all_jobs = self.store.list_all_jobs()?;
        let done_ids: BTreeSet<String> = all_jobs
            .iter()
            .filter(|j| j.state == JobState::Done)
            .map(|j| j.id.clone())
            .collect();
        all_jobs.retain(|j| {
            j.target_gpu == self.endpoint.gpu_key
                && (self.live_gpu_ticket.is_none() || report.job_ids.contains(&j.id))
        });
        all_jobs.sort_by(|a, b| {
            let ar = if a.want.kind == "still" { 0u8 } else { 1u8 };
            let br = if b.want.kind == "still" { 0u8 } else { 1u8 };
            ar.cmp(&br).then_with(|| a.id.cmp(&b.id))
        });

        for (idx, mut job) in all_jobs.into_iter().enumerate() {
            if !matches!(job.state, JobState::Planned | JobState::Lost) {
                continue;
            }
            let spec = self.store.load_spec(&job.id)?;
            if job.tries >= spec.max_tries.max(1) {
                continue;
            }
            if !spec.depends_on.iter().all(|d| done_ids.contains(d)) {
                report.waiting_dependencies += 1;
                continue;
            }
            let next_attempt = job.tries + 1;
            let pid = attempt_prompt_id(&job.id, next_attempt);
            let queue = self.client.get_queue()?;
            let hist = self.client.get_history(&pid)?;
            let already = queue.contains(&pid) || hist.is_some();
            if already {
                report.already_on_server += 1;
            } else {
                self.client.post_prompt(&pid, &spec.workflow)?;
                hook.on_point(CrashPoint::AfterPostPrompt(idx))?;
                report.submitted += 1;
            }
            job.state = JobState::Submitted;
            job.tries = next_attempt;
            job.history.push(JobHistoryEntry {
                at: now_rfc3339(),
                state: JobState::Submitted,
                note: Some(format!("attempt={next_attempt} pid={pid}")),
            });
            self.store.save_job(&job)?;
        }

        Ok(report)
    }

    pub fn collect(
        &self,
        max_duration: Option<Duration>,
        poll_interval: Duration,
    ) -> JobResult<CollectReport> {
        let mut hook = NoopCrashHook;
        self.collect_with_hook(max_duration, poll_interval, &mut hook)
    }

    pub fn collect_with_hook<H: CrashHook>(
        &self,
        max_duration: Option<Duration>,
        poll_interval: Duration,
        hook: &mut H,
    ) -> JobResult<CollectReport> {
        self.store.ensure_dirs()?;
        let started = Instant::now();
        let mut total = CollectReport::default();
        loop {
            let pass = self.collect_once(hook)?;
            total.collected += pass.collected;
            total.still_running = pass.still_running;
            total.lost_and_resubmitted += pass.lost_and_resubmitted;
            total.retried_after_failure += pass.retried_after_failure;
            total.failed_permanently += pass.failed_permanently;
            total.submitted_unblocked += pass.submitted_unblocked;
            total.skipped_locked += pass.skipped_locked;
            total.takes_created.extend(pass.takes_created);

            let Some(limit) = max_duration else { break };
            if limit.is_zero() || started.elapsed() >= limit || pass.still_running == 0 {
                break;
            }
            std::thread::sleep(poll_interval.min(limit.saturating_sub(started.elapsed())));
        }
        Ok(total)
    }

    fn collect_once<H: CrashHook>(&self, hook: &mut H) -> JobResult<CollectReport> {
        let mut report = CollectReport::default();
        let mut all_jobs = self.store.list_all_jobs()?;
        let mut done_ids: BTreeSet<String> = all_jobs
            .iter()
            .filter(|j| j.state == JobState::Done)
            .map(|j| j.id.clone())
            .collect();
        all_jobs.retain(|j| j.target_gpu == self.endpoint.gpu_key);

        let has_active = all_jobs
            .iter()
            .any(|j| !matches!(j.state, JobState::Done | JobState::Failed));
        if !has_active {
            return Ok(report);
        }

        let queue: QueueSnapshot = self.client.get_queue()?;

        all_jobs.sort_by(|a, b| {
            let rank = |s: JobState| match s {
                JobState::Submitted | JobState::Lost => 0u8,
                JobState::Planned => 1u8,
                JobState::Done | JobState::Failed => 2u8,
            };
            rank(a.state).cmp(&rank(b.state)).then_with(|| a.id.cmp(&b.id))
        });

        for (idx, snap) in all_jobs.into_iter().enumerate() {
            if matches!(snap.state, JobState::Done | JobState::Failed) {
                continue;
            }
            let Some(_lock) = self.store.try_acquire_collect_lock(&snap.id)? else {
                report.skipped_locked += 1;
                continue;
            };
            let mut job = self.store.load_job(&snap.id)?;
            if job.target_gpu != self.endpoint.gpu_key {
                continue;
            }
            if matches!(job.state, JobState::Done | JobState::Failed) {
                continue;
            }
            let spec = self.store.load_spec(&job.id)?;
            let max_tries = spec.max_tries.max(1);

            if job.state == JobState::Planned {
                if spec.depends_on.iter().all(|d| done_ids.contains(d)) && job.tries < max_tries {
                    self.resubmit(&mut job, &spec, &queue, "dependency unblocked")?;
                    report.submitted_unblocked += 1;
                }
                continue;
            }
            if job.state == JobState::Lost {
                if job.tries < max_tries {
                    self.resubmit(&mut job, &spec, &queue, "resubmitted from lost")?;
                    report.lost_and_resubmitted += 1;
                } else {
                    self.fail_permanently(&mut job, "lost and max tries exhausted")?;
                    report.failed_permanently += 1;
                }
                continue;
            }

            let pid = attempt_prompt_id(&job.id, job.tries.max(1));
            match self.client.get_history(&pid)? {
                Some(entry) => match entry.status {
                    HistoryStatus::Pending => report.still_running += 1,
                    HistoryStatus::Error(msg) => {
                        self.handle_failure(&mut job, &spec, &queue, &msg, &mut report)?;
                    }
                    HistoryStatus::Success => {
                        let take_id = deterministic_take_id(&job.id);
                        if let Some(existing) = self.existing_verified_take(&take_id, &job.id)? {
                            job.state = JobState::Done;
                            job.output = Some(existing.output);
                            job.error = None;
                            job.history.push(JobHistoryEntry {
                                at: now_rfc3339(),
                                state: JobState::Done,
                                note: Some(format!("recovered take={take_id}")),
                            });
                            self.store.save_job(&job)?;
                            done_ids.insert(job.id.clone());
                            report.collected += 1;
                            continue;
                        }
                        let Some(out_file) = entry.outputs.first() else {
                            self.handle_failure(
                                &mut job,
                                &spec,
                                &queue,
                                "server reported success with no outputs",
                                &mut report,
                            )?;
                            continue;
                        };
                        let bytes = self.client.download_output(out_file)?;
                        let expected_frames = if job.want.kind == "still" {
                            1
                        } else {
                            job.want.frames
                        };
                        let meta = match verify_output_dims(
                            &bytes,
                            job.want.size[0],
                            job.want.size[1],
                            expected_frames,
                        ) {
                            Ok(m) => m,
                            Err(err) => {
                                self.handle_failure(
                                    &mut job,
                                    &spec,
                                    &queue,
                                    &err.to_string(),
                                    &mut report,
                                )?;
                                continue;
                            }
                        };
                        let expected_sha = sha256_hex(&bytes);
                        let local_name = format!("out.{}", meta.format);
                        let written = self.store.save_take_output(&take_id, &local_name, &bytes)?;
                        let disk_sha = sha256_file(&written)?;
                        if disk_sha != expected_sha {
                            return Err(JobError::OutputVerification("post-write SHA mismatch".to_string()));
                        }
                        let output = JobOutput {
                            file: format!("takes/{take_id}/{local_name}"),
                            sha256: disk_sha,
                        };
                        let take = TakeRecord {
                            schema: SCHEMA_TAKE.to_string(),
                            id: take_id.clone(),
                            segment_id: job.want.segment_id.clone(),
                            kind: job.want.kind.clone(),
                            job_id: job.id.clone(),
                            target_gpu: job.target_gpu.clone(),
                            width: meta.width,
                            height: meta.height,
                            frames: meta.frames,
                            seed: job.want.seed,
                            output: output.clone(),
                            seconds: entry.elapsed_seconds.unwrap_or(0.0),
                        };
                        self.store.save_take_json(&take)?;
                        hook.on_point(CrashPoint::CollectAfterSaveTakeJson(idx))?;

                        job.state = JobState::Done;
                        job.output = Some(output);
                        job.error = None;
                        job.history.push(JobHistoryEntry {
                            at: now_rfc3339(),
                            state: JobState::Done,
                            note: Some(format!("take={take_id}")),
                        });
                        self.store.save_job(&job)?;
                        done_ids.insert(job.id.clone());
                        report.collected += 1;
                        report.takes_created.push(take_id);
                    }
                },
                None => {
                    if queue.contains(&pid) {
                        report.still_running += 1;
                    } else {
                        job.state = JobState::Lost;
                        job.history.push(JobHistoryEntry {
                            at: now_rfc3339(),
                            state: JobState::Lost,
                            note: Some("missing from server queue and history".to_string()),
                        });
                        self.store.save_job(&job)?;
                        if job.tries < max_tries {
                            self.resubmit(&mut job, &spec, &queue, "resubmitted after restart")?;
                            report.lost_and_resubmitted += 1;
                        } else {
                            self.fail_permanently(&mut job, "lost and max tries exhausted")?;
                            report.failed_permanently += 1;
                        }
                    }
                }
            }
        }
        Ok(report)
    }

    fn existing_verified_take(&self, take_id: &str, job_id: &str) -> JobResult<Option<TakeRecord>> {
        let Some(take) = self.store.load_take(take_id)? else {
            return Ok(None);
        };
        if take.job_id != job_id {
            return Ok(None);
        }
        let fname = Path::new(&take.output.file)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("out.bin");
        let full = self.store.take_dir(take_id).join(fname);
        if !full.exists() {
            return Ok(None);
        }
        if sha256_file(&full)? == take.output.sha256 {
            Ok(Some(take))
        } else {
            Ok(None)
        }
    }

    fn handle_failure(
        &self,
        job: &mut JobRecord,
        spec: &JobSpec,
        queue: &QueueSnapshot,
        reason: &str,
        report: &mut CollectReport,
    ) -> JobResult<()> {
        job.error = Some(reason.to_string());
        if job.tries < spec.max_tries.max(1) {
            job.history.push(JobHistoryEntry {
                at: now_rfc3339(),
                state: JobState::Failed,
                note: Some(format!("attempt {} failed: {reason}", job.tries)),
            });
            self.store.save_job(job)?;
            self.resubmit(job, spec, queue, "retry after failure")?;
            report.retried_after_failure += 1;
        } else {
            self.fail_permanently(job, reason)?;
            report.failed_permanently += 1;
        }
        Ok(())
    }

    fn resubmit(
        &self,
        job: &mut JobRecord,
        spec: &JobSpec,
        queue: &QueueSnapshot,
        note: &str,
    ) -> JobResult<()> {
        if self.live_gpu_ticket.is_some() {
            return Err(JobError::ServerRefused(
                "live GPU single-use ticket forbids automatic retries/resubmission".into(),
            ));
        }
        self.guard_live_submission(&[])?;
        let next = job.tries + 1;
        let pid = attempt_prompt_id(&job.id, next);
        if !queue.contains(&pid) && self.client.get_history(&pid)?.is_none() {
            self.client.post_prompt(&pid, &spec.workflow)?;
        }
        job.state = JobState::Submitted;
        job.tries = next;
        job.history.push(JobHistoryEntry {
            at: now_rfc3339(),
            state: JobState::Submitted,
            note: Some(format!("{note}; attempt={next}")),
        });
        self.store.save_job(job)
    }

    fn fail_permanently(&self, job: &mut JobRecord, reason: &str) -> JobResult<()> {
        job.state = JobState::Failed;
        job.error = Some(reason.to_string());
        job.history.push(JobHistoryEntry {
            at: now_rfc3339(),
            state: JobState::Failed,
            note: Some(format!("stopped after {} tries: {reason}", job.tries)),
        });
        self.store.save_job(job)
    }
}
