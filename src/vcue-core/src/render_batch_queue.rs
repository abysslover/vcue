//! Multi-job sequential GPU render batch queue ported from `q.py` + `go.py`.
//!
//! Enforces every Order 3 safety invariant:
//! - Policy `max_batch_jobs` fail-closed check: refuses ALL jobs (0 sent) if `gpu_policy.json`
//!   lacks a positive `max_batch_jobs` or if the list exceeds it.
//! - Per-job re-validation of `allow_live_gpu`, reserved GPU policy, `vcue_cluster.json`
//!   `allow: false`, policy-gated node-bound `:18191`, `gen_08` guard, and graph/file integrity.
//! - Consecutive error stop (`4` errors stops the GPU queue) and per-job retry cap (`3` tries).
//! - Skip-existing outputs + crash-safe `work/render_batch_active_<machine>.json` resume
//!   (`GET /queue` -> `GET /history` check) guaranteeing 0 duplicate submissions and 0 missing
//!   outputs across mid-run kills.
//! - `go.py`-compatible ~80s portioning with `$TMPDIR/g9/<machine>.lock` OS `flock` released
//!   between portions.

use crate::render_batch_io::{
    acquire_batch_lock, append_timing_row, format_seconds_json, persist_validated_output_file,
    register_output_in_project, run_one_batch_job_with_persist_retry, BatchJobError,
    PersistBatchOutput,
};
pub use crate::render_batch_multi::{
    run_render_batch_queue_multi, MachineBatchSummary, MultiMachineBatchReport,
};
pub use crate::render_batch_prepare::load_render_batch_job_files;
use crate::render_batch_prepare::{
    job_input_paths, job_waits_for_queued_output, resolve_batch_gpu_target,
    validate_and_prepare_job, validate_per_job_gpu_gates, validate_policy_batch_limit,
    with_node_gpu_lock_override,
};
pub use crate::render_batch_resume::{discard_batch_active_checkpoint, discard_batch_active_checkpoints, inspect_batch_active_checkpoint};
use crate::render_batch_resume::{
    active_checkpoint_path, build_recipe_for_batch, clear_checkpoint,
    scan_other_machine_active_outputs, try_resume_active_checkpoint, write_checkpoint,
    BatchActiveCheckpoint, OutputClaimGuard, BATCH_DISCARD_HINT,
    STAGE_OUTPUT_WRITTEN_PENDING_REGISTER, STAGE_SUBMISSION_CONFIRMED, STAGE_SUBMISSION_UNCERTAIN,
};
use crate::still_image_correction::normalize_lexical_path;
use crate::v4_live_gpu_lock::{canonical_node_gpu_stem, mint_fresh_prompt_id};
use crate::v4_pipeline_backends::resolve_workspace_path;
use crate::voice_silence_warn::{collect_batch_voice_silence_warnings, emit_voice_silence_warnings_stderr, VoiceSilenceWarning};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use vcue_job::time::now_rfc3339;
use vcue_job::{
    partition_jobs_into_portions, LiveComfyAdapter, LiveComfySubmitRequest, LiveGpuTimeouts,
    LivePollError, LivePromptSubmitError, RenderBatchJob, TransportPlan,
    DEFAULT_PORTION_BUDGET_SECS, DEFAULT_PORTION_RELEASE_PAUSE_MS,
};
use vcue_model::GpuRole;

pub const MAX_BATCH_TRIES_PER_JOB: u32 = 3;
pub const MAX_BATCH_CONSECUTIVE_ERRORS: u32 = 4;

#[derive(Debug, Clone)]
pub struct RenderBatchQueueConfig {
    pub machine_name: String,
    pub target_node_id: String,
    pub target_gpu_index: u32,
    pub target_gpu_role: GpuRole,
    pub target_endpoint: String,
    pub approved_endpoint: String,
    pub portion_budget_secs: f64,
    pub portion_release_pause_ms: u64,
    pub retry_delay_ms: u64,
    pub lock_path_override: Option<PathBuf>,
    pub cluster_path_override: Option<PathBuf>,
    pub timeouts: LiveGpuTimeouts,
}

impl Default for RenderBatchQueueConfig {
    fn default() -> Self {
        Self {
            machine_name: "gpu1".to_string(),
            target_node_id: "gpu1".to_string(),
            target_gpu_index: 0,
            target_gpu_role: GpuRole::General,
            target_endpoint: String::new(),
            approved_endpoint: String::new(),
            portion_budget_secs: DEFAULT_PORTION_BUDGET_SECS,
            portion_release_pause_ms: DEFAULT_PORTION_RELEASE_PAUSE_MS,
            retry_delay_ms: 5000,
            lock_path_override: None,
            cluster_path_override: None,
            timeouts: LiveGpuTimeouts::from_env(),
        }
    }
}

impl RenderBatchQueueConfig {
    pub fn with_approved_endpoint(mut self, ep: impl Into<String>) -> Self {
        let s = ep.into();
        (self.approved_endpoint, self.target_endpoint) = (s.clone(), s);
        self
    }
    pub fn with_cluster_path(mut self, p: impl Into<PathBuf>) -> Self { self.cluster_path_override = Some(p.into()); self }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchDryRunItem {
    pub out: String,
    pub make: String,
    pub skipped_existing: bool,
    pub workflow_sha: Option<String>,
    pub shot_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatchDryRunReport {
    pub machine: String,
    pub node_id: String,
    pub gpu_index: u32,
    pub endpoint: String,
    pub max_batch_jobs: usize,
    pub total_jobs: usize,
    pub to_run_jobs: usize,
    pub skipped_existing: usize,
    pub portion_count: usize,
    pub items: Vec<BatchDryRunItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub voice_silence_warnings: Vec<VoiceSilenceWarning>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport_plan: Option<TransportPlan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatchQueueRunReport {
    pub machine: String,
    pub max_batch_jobs: usize,
    pub total_jobs: usize,
    pub completed: usize,
    pub resumed: usize,
    pub skipped_existing: usize,
    pub failed: Vec<String>,
    pub remaining: Vec<String>,
    pub stopped_on_consecutive_errors: bool,
    pub portions_executed: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub voice_silence_warnings: Vec<VoiceSilenceWarning>,
}

/// Validates the entire batch list (policy `max_batch_jobs`, GPU gates, all inputs & graphs
/// including chained outputs produced by earlier jobs, `shot_id` existence, and `go.py`-style
/// ~80s portioning) with ZERO uploads and ZERO HTTP requests.
pub fn dry_run_render_batch_queue(
    workspace_dir: &Path,
    jobs: &[RenderBatchJob],
    cfg: &RenderBatchQueueConfig,
) -> Result<BatchDryRunReport, String> {
    let max_batch_jobs = validate_policy_batch_limit(jobs.len())?;
    let resolved = resolve_batch_gpu_target(workspace_dir, cfg, true)?;
    let endpoint = resolved.endpoint;

    let mut items = Vec::with_capacity(jobs.len());
    let mut pending = Vec::new();
    let mut skipped_existing = 0usize;
    let mut planned_outs: BTreeSet<PathBuf> = BTreeSet::new();

    for job in jobs {
        let out_abs = normalize_lexical_path(&resolve_workspace_path(workspace_dir, &job.out));
        if out_abs.is_file() {
            skipped_existing += 1;
            planned_outs.insert(out_abs);
            items.push(BatchDryRunItem {
                out: job.out.clone(),
                make: job.make.clone(),
                skipped_existing: true,
                workflow_sha: None,
                shot_id: job.shot_id.clone(),
            });
            continue;
        }
        let prep = validate_and_prepare_job(workspace_dir, job, None, Some(&planned_outs), false)?;
        planned_outs.insert(out_abs);
        items.push(BatchDryRunItem {
            out: job.out.clone(),
            make: job.make.clone(),
            skipped_existing: false,
            workflow_sha: Some(prep.workflow_sha),
            shot_id: job.shot_id.clone(),
        });
        pending.push(job.clone());
    }

    let voice_silence_warnings = collect_batch_voice_silence_warnings(workspace_dir, &pending);
    let portions = partition_jobs_into_portions(pending.clone(), cfg.portion_budget_secs);
    Ok(BatchDryRunReport {
        machine: cfg.machine_name.clone(),
        node_id: cfg.target_node_id.clone(),
        gpu_index: cfg.target_gpu_index,
        endpoint,
        max_batch_jobs,
        total_jobs: jobs.len(),
        to_run_jobs: pending.len(),
        skipped_existing,
        portion_count: portions.len(),
        items,
        voice_silence_warnings,
        transport_plan: resolved.transport_plan,
        cluster_path: resolved.cluster_path,
    })
}

/// Runs a multi-job render batch sequentially on a single GPU machine (`gpu1`), splitting work
/// into `go.py`-style ~80s portions guarded by `$TMPDIR/g9/<machine>.lock` (`flock`), skipping
/// existing outputs, resuming any crashed in-flight prompt without duplication, retrying each
/// job up to 3 times (with a fresh `prompt_id` each retry), stopping immediately on uncertain
/// server state, and stopping after 4 consecutive definite errors.
pub fn run_render_batch_queue(
    workspace_dir: &Path,
    jobs: &[RenderBatchJob],
    cfg: &RenderBatchQueueConfig,
    cancel: Arc<AtomicBool>,
) -> Result<BatchQueueRunReport, String> {
    let max_batch_jobs = validate_policy_batch_limit(jobs.len())?;
    let initial_endpoint = validate_per_job_gpu_gates(workspace_dir, cfg)?;
    let lock_stem = canonical_node_gpu_stem(&cfg.target_node_id, cfg.target_gpu_index);
    let lock_cfg = with_node_gpu_lock_override(cfg)?;
    let ckpt_path = active_checkpoint_path(workspace_dir, &lock_stem);

    let mut resumed = 0usize;
    let mut completed = 0usize;
    let mut skipped_existing = 0usize;
    let mut failed: Vec<String> = Vec::new();
    let mut remaining: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut stopped_on_consecutive_errors = false;
    let mut consecutive_errors = 0u32;
    let mut portions_executed = 0usize;
    let mut resumed_outs: BTreeSet<PathBuf> = BTreeSet::new();

    {
        let _gpu_lock = acquire_batch_lock(&lock_cfg)?;
        let (resumed_opt, note_opt) = try_resume_active_checkpoint(
            workspace_dir,
            jobs,
            cfg,
            &initial_endpoint,
            &ckpt_path,
            &cancel,
        )?;
        if let Some(resumed_out) = resumed_opt {
            resumed += 1;
            completed += 1;
            if let Some(note) = note_opt {
                notes.push(format!("{resumed_out}: {note}"));
            }
            resumed_outs.insert(normalize_lexical_path(&resolve_workspace_path(
                workspace_dir,
                &resumed_out,
            )));
        }
    }

    let mut pending = Vec::new();
    let other_active = scan_other_machine_active_outputs(workspace_dir, &[&lock_stem]);
    let mut externally_pending_outs: BTreeSet<PathBuf> = other_active.keys().cloned().collect();
    for job in jobs {
        let out_abs = normalize_lexical_path(&resolve_workspace_path(workspace_dir, &job.out));
        if resumed_outs.contains(&out_abs) {
            continue;
        }
        if out_abs.is_file() {
            skipped_existing += 1;
        } else if externally_pending_outs.contains(&out_abs) {
            remaining.push(job.out.clone());
        } else {
            pending.push(job.clone());
        }
    }

    let mut warn_jobs = pending.clone();
    for job in jobs {
        let out_abs = normalize_lexical_path(&resolve_workspace_path(workspace_dir, &job.out));
        if resumed_outs.contains(&out_abs) {
            warn_jobs.push(job.clone());
        }
    }
    let voice_silence_warnings = collect_batch_voice_silence_warnings(workspace_dir, &warn_jobs);
    emit_voice_silence_warnings_stderr(&voice_silence_warnings);

    let mut failed_outs: BTreeMap<PathBuf, String> = BTreeMap::new();
    let mut claimed_by_other: Vec<String> = Vec::new();
    let mut cross_portion_deferrals = 0usize;
    let max_cross_portion_deferrals = pending.len().saturating_mul(2).saturating_add(4);
    let mut portions: VecDeque<Vec<RenderBatchJob>> =
        partition_jobs_into_portions(pending, cfg.portion_budget_secs).into();

    while let Some(portion) = portions.pop_front() {
        if cancel.load(Ordering::SeqCst) || stopped_on_consecutive_errors {
            for j in portion {
                remaining.push(j.out);
            }
            continue;
        }

        let _gpu_lock = acquire_batch_lock(&lock_cfg)?;
        // R34 P1: always re-check active checkpoint after acquiring the machine lock.
        if ckpt_path.is_file() {
            let ep_now = validate_per_job_gpu_gates(workspace_dir, cfg)?;
            let (resumed_opt, note_opt) = try_resume_active_checkpoint(
                workspace_dir,
                jobs,
                cfg,
                &ep_now,
                &ckpt_path,
                &cancel,
            )?;
            if let Some(resumed_out) = resumed_opt {
                resumed += 1;
                completed += 1;
                if let Some(note) = note_opt {
                    notes.push(format!("{resumed_out}: {note}"));
                }
                resumed_outs.insert(normalize_lexical_path(&resolve_workspace_path(
                    workspace_dir,
                    &resumed_out,
                )));
            }
        }
        portions_executed += 1;

        let mut q: VecDeque<(RenderBatchJob, u32)> =
            portion.into_iter().map(|j| (j, 0u32)).collect();
        let mut consecutive_deferrals = 0usize;

        while let Some((job, tries)) = q.pop_front() {
            if cancel.load(Ordering::SeqCst) {
                remaining.push(job.out);
                while let Some((rest, _)) = q.pop_front() {
                    remaining.push(rest.out);
                }
                break;
            }
            let out_abs = normalize_lexical_path(&resolve_workspace_path(workspace_dir, &job.out));
            if resumed_outs.contains(&out_abs) {
                consecutive_deferrals = 0;
                continue;
            }
            if out_abs.is_file() {
                skipped_existing += 1;
                consecutive_deferrals = 0;
                continue;
            }

            let other_active_now =
                scan_other_machine_active_outputs(workspace_dir, &[&lock_stem]);
            if other_active_now.contains_key(&out_abs) {
                externally_pending_outs.insert(out_abs);
                remaining.push(job.out);
                consecutive_deferrals = 0;
                continue;
            }

            let inputs = job_input_paths(workspace_dir, &job);
            let dep_external = inputs.iter().any(|p| {
                !p.is_file()
                    && (externally_pending_outs.contains(p)
                        || other_active_now.contains_key(p)
                        || OutputClaimGuard::is_claimed_by_other(workspace_dir, p))
            });
            if dep_external {
                externally_pending_outs.insert(out_abs);
                remaining.push(job.out);
                consecutive_deferrals = 0;
                continue;
            }

            let dep_failed = inputs
                .into_iter()
                .find_map(|p| {
                    (!p.is_file())
                        .then(|| failed_outs.get(&p).map(|r| (p.display().to_string(), r.clone())))
                        .flatten()
                });
            if let Some((dep_path, reason)) = dep_failed {
                let err_msg = format!("input '{dep_path}' failed: {reason}");
                append_timing_row(
                    workspace_dir,
                    &json!({
                        "out": job.out, "on": cfg.machine_name,
                        "seconds": Value::Null, "all": 0, "left": q.len(), "error": err_msg,
                    }),
                );
                failed_outs.insert(out_abs, err_msg);
                failed.push(job.out);
                consecutive_deferrals = 0;
                continue;
            }

            // Defer behind any missing input still queued in this portion OR a later portion.
            let queued_in_portion: BTreeSet<PathBuf> = q
                .iter()
                .map(|(j, _)| normalize_lexical_path(&resolve_workspace_path(workspace_dir, &j.out)))
                .collect();
            if consecutive_deferrals <= q.len()
                && job_waits_for_queued_output(workspace_dir, &job, &queued_in_portion)
            {
                q.push_back((job, tries));
                consecutive_deferrals += 1;
                continue;
            }
            let queued_later: BTreeSet<PathBuf> = portions
                .iter()
                .flat_map(|p| p.iter())
                .map(|j| normalize_lexical_path(&resolve_workspace_path(workspace_dir, &j.out)))
                .collect();
            if cross_portion_deferrals < max_cross_portion_deferrals
                && job_waits_for_queued_output(workspace_dir, &job, &queued_later)
            {
                cross_portion_deferrals += 1;
                portions.push_back(vec![job]);
                consecutive_deferrals = 0;
                continue;
            }
            consecutive_deferrals = 0;

            let claim = match OutputClaimGuard::try_claim(workspace_dir, &job.out, &lock_stem)
            {
                Ok(Some(c)) => c,
                Ok(None) => {
                    externally_pending_outs.insert(out_abs);
                    claimed_by_other.push(job.out);
                    continue;
                }
                Err(e) => return Err(e),
            };
            if out_abs.is_file() {
                drop(claim);
                skipped_existing += 1;
                continue;
            }
            if scan_other_machine_active_outputs(workspace_dir, &[&lock_stem])
                .contains_key(&out_abs)
            {
                drop(claim);
                externally_pending_outs.insert(out_abs);
                remaining.push(job.out);
                continue;
            }

            let t0 = Instant::now();
            let ep_now = validate_per_job_gpu_gates(workspace_dir, cfg)
                .unwrap_or_else(|_| initial_endpoint.clone());
            let res = run_one_batch_job_with_persist_retry(
                workspace_dir,
                &job,
                jobs,
                cfg,
                &ep_now,
                &ckpt_path,
                &out_abs,
                &cancel,
            );
            drop(claim);
            let all_secs = t0.elapsed().as_secs_f64().round() as u64;

            match res {
                Ok((gen_secs, note)) => {
                    consecutive_errors = 0;
                    completed += 1;
                    if let Some(n) = note {
                        notes.push(format!("{}: {n}", job.out));
                    }
                    append_timing_row(
                        workspace_dir,
                        &json!({
                            "out": job.out,
                            "on": cfg.machine_name,
                            "seconds": format_seconds_json(gen_secs),
                            "all": all_secs,
                            "left": q.len(),
                            "error": Value::Null,
                        }),
                    );
                }
                Err(BatchJobError::PersistRetryable(err_msg))
                | Err(BatchJobError::Uncertain(err_msg)) => {
                    if cancel.load(Ordering::SeqCst) {
                        remaining.push(job.out);
                        while let Some((rest, _)) = q.pop_front() {
                            remaining.push(rest.out);
                        }
                        break;
                    }
                    append_timing_row(
                        workspace_dir,
                        &json!({
                            "out": job.out,
                            "on": cfg.machine_name,
                            "seconds": Value::Null,
                            "all": all_secs,
                            "left": q.len(),
                            "error": err_msg,
                        }),
                    );
                    return Err(format!(
                        "batch queue stopped fail-closed on uncertain state for '{}' (checkpoint preserved; {BATCH_DISCARD_HINT}): {err_msg}",
                        job.out
                    ));
                }
                Err(BatchJobError::RegisterFailed(err_msg)) => {
                    append_timing_row(
                        workspace_dir,
                        &json!({
                            "out": job.out,
                            "on": cfg.machine_name,
                            "seconds": Value::Null,
                            "all": all_secs,
                            "left": q.len(),
                            "error": err_msg,
                        }),
                    );
                    failed_outs.insert(out_abs, err_msg.clone());
                    failed.push(job.out);
                    return Err(format!(
                        "batch job output saved but shot registration failed (checkpoint preserved for register-only retry; {BATCH_DISCARD_HINT}): {err_msg}"
                    ));
                }
                Err(BatchJobError::Permanent(err_msg)) => {
                    consecutive_errors += 1;
                    append_timing_row(
                        workspace_dir,
                        &json!({
                            "out": job.out,
                            "on": cfg.machine_name,
                            "seconds": Value::Null,
                            "all": all_secs,
                            "left": q.len(),
                            "error": err_msg,
                        }),
                    );
                    failed_outs.insert(out_abs, err_msg);
                    failed.push(job.out);
                    if consecutive_errors >= MAX_BATCH_CONSECUTIVE_ERRORS {
                        stopped_on_consecutive_errors = true;
                        while let Some((rest, _)) = q.pop_front() {
                            remaining.push(rest.out);
                        }
                        break;
                    }
                }
                Err(BatchJobError::Retryable(err_msg)) => {
                    if cancel.load(Ordering::SeqCst) {
                        remaining.push(job.out);
                        while let Some((rest, _)) = q.pop_front() {
                            remaining.push(rest.out);
                        }
                        break;
                    }
                    consecutive_errors += 1;
                    let next_tries = tries + 1;
                    append_timing_row(
                        workspace_dir,
                        &json!({
                            "out": job.out,
                            "on": cfg.machine_name,
                            "seconds": Value::Null,
                            "all": all_secs,
                            "left": q.len(),
                            "error": err_msg,
                        }),
                    );
                    if next_tries < MAX_BATCH_TRIES_PER_JOB {
                        q.push_back((job, next_tries));
                    } else {
                        failed_outs.insert(out_abs, err_msg);
                        failed.push(job.out);
                    }
                    if consecutive_errors >= MAX_BATCH_CONSECUTIVE_ERRORS {
                        stopped_on_consecutive_errors = true;
                        while let Some((rest, _)) = q.pop_front() {
                            remaining.push(rest.out);
                        }
                        break;
                    }
                    if cfg.retry_delay_ms > 0 {
                        thread::sleep(Duration::from_millis(cfg.retry_delay_ms));
                    }
                }
            }
        }

        drop(_gpu_lock);
        if !portions.is_empty()
            && !stopped_on_consecutive_errors
            && !cancel.load(Ordering::SeqCst)
            && cfg.portion_release_pause_ms > 0
        {
            thread::sleep(Duration::from_millis(cfg.portion_release_pause_ms));
        }
    }

    for out in claimed_by_other {
        let abs = resolve_workspace_path(workspace_dir, &out);
        if abs.is_file() {
            skipped_existing += 1;
        } else {
            remaining.push(out);
        }
    }

    Ok(BatchQueueRunReport {
        machine: lock_stem,
        max_batch_jobs,
        total_jobs: jobs.len(),
        completed,
        resumed,
        skipped_existing,
        failed,
        remaining,
        stopped_on_consecutive_errors,
        portions_executed,
        notes,
        voice_silence_warnings,
    })
}

pub(crate) fn run_one_batch_job(
    workspace_dir: &Path,
    job: &RenderBatchJob,
    cfg: &RenderBatchQueueConfig,
    ckpt_path: &Path,
    cancel: &AtomicBool,
) -> Result<(Option<f64>, Option<String>), BatchJobError> {
    if ckpt_path.is_file() {
        return Err(BatchJobError::Uncertain(format!(
            "refusing to overwrite existing active batch checkpoint {} ({BATCH_DISCARD_HINT})",
            ckpt_path.display()
        )));
    }
    let endpoint = validate_per_job_gpu_gates(workspace_dir, cfg).map_err(BatchJobError::Permanent)?;
    // Validate job locally BEFORE any upload so bad shot_id/args/out fail permanently with 0 HTTP calls
    validate_and_prepare_job(workspace_dir, job, None, None, false)
        .map_err(BatchJobError::Permanent)?;
    let prep = validate_and_prepare_job(
        workspace_dir,
        job,
        Some((&endpoint, &endpoint, cfg.timeouts, cancel)),
        None,
        false,
    )
    .map_err(BatchJobError::Retryable)?;

    let client_pid = mint_fresh_prompt_id(
        "vcue_batch",
        &format!("{}:{}:{}", cfg.machine_name, job.out, prep.workflow_sha),
    );
    let mut ckpt = BatchActiveCheckpoint {
        out: job.out.clone(),
        make: job.make.clone(),
        prompt_id: client_pid.clone(),
        endpoint: endpoint.clone(),
        workflow_sha: prep.workflow_sha.clone(),
        prompt: prep.prompt.clone(),
        seed: prep.seed,
        steps: prep.steps,
        inputs: prep.inputs.clone(),
        role_inputs: prep.role_inputs.clone(),
        shot_id: job.shot_id.clone(),
        tier: job.tier.clone(),
        select: job.select,
        started_at: now_rfc3339(),
        stage: STAGE_SUBMISSION_UNCERTAIN.to_string(),
    };
    write_checkpoint(ckpt_path, &ckpt).map_err(BatchJobError::Permanent)?;

    let adapter_req = LiveComfySubmitRequest {
        endpoint_url: endpoint.clone(),
        approved_endpoint: endpoint.clone(),
        allow_live_gpu: true,
        explicit_user_confirmed: true,
        target_node_id: cfg.target_node_id.clone(),
        target_gpu_index: cfg.target_gpu_index,
        target_gpu_role: cfg.target_gpu_role,
        episode_or_chapter_id: String::new(),
        project_title: String::new(),
        workspace_path: workspace_dir.to_path_buf(),
        guidance_path: None,
        extra_paths: Vec::new(),
        extra_tags: vec![job.out.clone()],
        prompt_id: client_pid,
        workflow: prep.workflow,
        expected_media: prep.expected_media,
        timeouts: cfg.timeouts,
    };

    let server_id = match LiveComfyAdapter::submit_prompt_classified(&adapter_req, cancel) {
        Ok(id) => id,
        Err(LivePromptSubmitError::RefusedBeforeSend(e)) => {
            clear_checkpoint(ckpt_path);
            return Err(BatchJobError::Permanent(e.to_string()));
        }
        Err(LivePromptSubmitError::ConnectFailed(m))
        | Err(LivePromptSubmitError::ClientRejected { message: m, .. }) => {
            clear_checkpoint(ckpt_path);
            return Err(BatchJobError::Retryable(m));
        }
        Err(LivePromptSubmitError::CancelledInFlight(m)) => {
            return Err(BatchJobError::Uncertain(m));
        }
        Err(LivePromptSubmitError::Uncertain(e)) => {
            return Err(BatchJobError::Uncertain(e.to_string()));
        }
    };
    ckpt.prompt_id = server_id.clone();
    ckpt.stage = STAGE_SUBMISSION_CONFIRMED.to_string();
    write_checkpoint(ckpt_path, &ckpt).map_err(BatchJobError::Uncertain)?;

    let out = match LiveComfyAdapter::poll_and_download_classified(
        &endpoint,
        &endpoint,
        &server_id,
        prep.expected_media,
        cfg.timeouts,
        cancel,
    ) {
        Ok(v) => v,
        Err(LivePollError::ExecutionError(m)) | Err(LivePollError::OutputInvalid(m)) => {
            clear_checkpoint(ckpt_path);
            return Err(BatchJobError::Retryable(m));
        }
        Err(LivePollError::Cancelled {
            message,
            confirmed_cleared,
        }) => {
            if confirmed_cleared {
                clear_checkpoint(ckpt_path);
                return Err(BatchJobError::Retryable(message));
            }
            return Err(BatchJobError::Uncertain(message));
        }
        Err(LivePollError::Uncertain(m)) => return Err(BatchJobError::Uncertain(m)),
    };

    let (written_abs, probed) = match persist_validated_output_file(
        workspace_dir,
        &job.out,
        &out.bytes,
        prep.expected_media,
        cancel,
    )
    .map_err(BatchJobError::PersistRetryable)?
    {
        PersistBatchOutput::WrittenOrIdentical { out_abs, probed } => (out_abs, probed),
        PersistBatchOutput::CollidedPreserved {
            out_abs,
            preserved_path,
        } => {
            clear_checkpoint(ckpt_path);
            return Err(BatchJobError::Permanent(format!(
                "output '{}' appeared with different contents while batch render ran (original file untouched); generated file preserved at '{}'",
                out_abs.display(),
                preserved_path.display()
            )));
        }
    };

    let mut selection_note = None;
    if let Some(ref sid) = job.shot_id {
        ckpt.stage = STAGE_OUTPUT_WRITTEN_PENDING_REGISTER.to_string();
        write_checkpoint(ckpt_path, &ckpt).map_err(BatchJobError::RegisterFailed)?;
        let recipe = build_recipe_for_batch(
            &job.make,
            prep.workflow_sha,
            prep.prompt,
            prep.seed,
            prep.inputs,
            prep.role_inputs,
        );
        selection_note = register_output_in_project(
            workspace_dir,
            &written_abs,
            &job.make,
            &probed,
            sid,
            job.tier.as_deref(),
            recipe,
            job.select,
        )
        .map_err(BatchJobError::RegisterFailed)?;
    }

    clear_checkpoint(ckpt_path);
    Ok((out.elapsed_seconds, selection_note))
}
