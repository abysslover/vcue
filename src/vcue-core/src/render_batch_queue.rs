//! Multi-job sequential GPU render batch queue ported from `q.py` + `go.py`.
//!
//! Enforces every Order 3 safety invariant:
//! - Policy `max_batch_jobs` fail-closed check: refuses ALL jobs (0 sent) if `gpu_policy.json`
//!   lacks a positive `max_batch_jobs` or if the list exceeds it.
//! - Per-job re-validation of `allow_live_gpu`, reserved GPU policy, `vcue_cluster.json`
//!   `allow: false`, unconditional `:18191` block, `gen_08` guard, and graph/file integrity.
//! - Consecutive error stop (`4` errors stops the GPU queue) and per-job retry cap (`3` tries).
//! - Skip-existing outputs + crash-safe `work/render_batch_active_<machine>.json` resume
//!   (`GET /queue` -> `GET /history` check) guaranteeing 0 duplicate submissions and 0 missing
//!   outputs across mid-run kills.
//! - `go.py`-compatible ~80s portioning with `$TMPDIR/g9/<machine>.lock` OS `flock` released
//!   between portions.

pub use crate::render_batch_prepare::load_render_batch_job_files;
use crate::render_batch_prepare::{
    persist_output_and_register, validate_and_prepare_job, validate_per_job_gpu_gates,
    validate_policy_batch_limit,
};
use crate::v4_pipeline_backends::{resolve_workspace_path, slugify_id};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use vcue_job::crypto::{uuid_v5, VCUE_JOB_NAMESPACE};
use vcue_job::time::now_rfc3339;
use vcue_job::{
    partition_jobs_into_portions, ExpectedMediaKind, GpuMachineLock, LiveComfyAdapter,
    LiveComfySubmitRequest, LiveGpuTimeouts, LivePollError, LivePromptSubmitError, RenderBatchJob,
    DEFAULT_PORTION_BUDGET_SECS, DEFAULT_PORTION_RELEASE_PAUSE_MS,
};
use vcue_model::{load_json, save_json_atomic, FileRef, GpuRole, Recipe, RoleBoundInput};

pub const MAX_BATCH_TRIES_PER_JOB: u32 = 3;
pub const MAX_BATCH_CONSECUTIVE_ERRORS: u32 = 4;
const BATCH_TIMES_LOG_REL: &str = "work/render_batch_times.jsonl";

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
            timeouts: LiveGpuTimeouts::from_env(),
        }
    }
}

impl RenderBatchQueueConfig {
    pub fn with_approved_endpoint(mut self, ep: impl Into<String>) -> Self {
        let s = ep.into();
        self.approved_endpoint = s.clone();
        self.target_endpoint = s;
        self
    }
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct BatchActiveCheckpoint {
    out: String,
    make: String,
    prompt_id: String,
    endpoint: String,
    workflow_sha: String,
    prompt: String,
    seed: u64,
    inputs: Vec<FileRef>,
    #[serde(default)]
    role_inputs: Vec<RoleBoundInput>,
    shot_id: Option<String>,
    tier: Option<String>,
    started_at: String,
}

fn active_checkpoint_path(workspace_dir: &Path, machine: &str) -> PathBuf {
    let clean = slugify_id(machine);
    workspace_dir
        .join("work")
        .join(format!("render_batch_active_{clean}.json"))
}

fn read_checkpoint(path: &Path) -> Result<Option<BatchActiveCheckpoint>, String> {
    if !path.is_file() {
        return Ok(None);
    }
    load_json::<BatchActiveCheckpoint>(path)
        .map(Some)
        .map_err(|e| format!("read {}: {e}", path.display()))
}

fn write_checkpoint(path: &Path, rec: &BatchActiveCheckpoint) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }
    save_json_atomic(path, rec)
        .map(|_| ())
        .map_err(|e| format!("save {}: {e}", path.display()))
}

fn clear_checkpoint(path: &Path) {
    let _ = fs::remove_file(path);
}

fn append_timing_row(workspace_dir: &Path, row: &Value) {
    let path = workspace_dir.join(BATCH_TIMES_LOG_REL);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{row}");
    }
}

/// Validates the entire batch list (policy `max_batch_jobs`, GPU gates, all inputs & graphs,
/// and `go.py`-style ~80s portioning) with ZERO uploads and ZERO HTTP requests.
pub fn dry_run_render_batch_queue(
    workspace_dir: &Path,
    jobs: &[RenderBatchJob],
    cfg: &RenderBatchQueueConfig,
) -> Result<BatchDryRunReport, String> {
    let max_batch_jobs = validate_policy_batch_limit(jobs.len())?;
    let endpoint = validate_per_job_gpu_gates(workspace_dir, cfg)?;

    let mut items = Vec::with_capacity(jobs.len());
    let mut pending = Vec::new();
    let mut skipped_existing = 0usize;

    for job in jobs {
        let out_abs = resolve_workspace_path(workspace_dir, &job.out);
        if out_abs.is_file() {
            skipped_existing += 1;
            items.push(BatchDryRunItem {
                out: job.out.clone(),
                make: job.make.clone(),
                skipped_existing: true,
                workflow_sha: None,
                shot_id: job.shot_id.clone(),
            });
            continue;
        }
        let prep = validate_and_prepare_job(workspace_dir, job, None)?;
        items.push(BatchDryRunItem {
            out: job.out.clone(),
            make: job.make.clone(),
            skipped_existing: false,
            workflow_sha: Some(prep.workflow_sha),
            shot_id: job.shot_id.clone(),
        });
        pending.push(job.clone());
    }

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
    })
}

fn try_resume_active_checkpoint(
    workspace_dir: &Path,
    cfg: &RenderBatchQueueConfig,
    endpoint: &str,
    ckpt_path: &Path,
    cancel: &AtomicBool,
) -> Result<Option<String>, String> {
    let Some(active) = read_checkpoint(ckpt_path)? else {
        return Ok(None);
    };
    let out_abs = resolve_workspace_path(workspace_dir, &active.out);
    if out_abs.is_file() {
        clear_checkpoint(ckpt_path);
        return Ok(None);
    }
    let queue = LiveComfyAdapter::get_queue(endpoint, endpoint, cfg.timeouts, cancel)
        .map_err(|e| format!("resume check GET /queue failed: {e}"))?;
    let mut known = queue.contains(&active.prompt_id);
    if !known {
        if let Ok(Some(_)) = LiveComfyAdapter::get_history_once(
            endpoint,
            endpoint,
            &active.prompt_id,
            cfg.timeouts,
            cancel,
        ) {
            known = true;
        }
    }
    if !known {
        clear_checkpoint(ckpt_path);
        return Ok(None);
    }

    let expected_media = if active.make.eq_ignore_ascii_case("still") {
        ExpectedMediaKind::Png
    } else {
        ExpectedMediaKind::Mp4
    };
    let out = match LiveComfyAdapter::poll_and_download_classified(
        endpoint,
        endpoint,
        &active.prompt_id,
        expected_media,
        cfg.timeouts,
        cancel,
    ) {
        Ok(v) => v,
        Err(LivePollError::ExecutionError(m)) | Err(LivePollError::OutputInvalid(m)) => {
            clear_checkpoint(ckpt_path);
            return Err(m);
        }
        Err(LivePollError::Cancelled {
            message,
            confirmed_cleared,
        }) => {
            if confirmed_cleared {
                clear_checkpoint(ckpt_path);
            }
            return Err(message);
        }
        Err(LivePollError::Uncertain(m)) => return Err(m),
    };

    let recipe = Recipe {
        engine: if active.make.eq_ignore_ascii_case("still") {
            "comfyui:qwen_image_edit_2511".to_string()
        } else {
            "comfyui:minimax_h3".to_string()
        },
        workflow_sha: active.workflow_sha,
        prompt: active.prompt,
        seed: active.seed,
        inputs: active.inputs,
        role_inputs: active.role_inputs,
    };
    persist_output_and_register(
        workspace_dir,
        &active.out,
        &active.make,
        &out.bytes,
        expected_media,
        active.shot_id.as_deref(),
        active.tier.as_deref(),
        recipe,
        cancel,
    )?;
    clear_checkpoint(ckpt_path);
    Ok(Some(active.out))
}

/// Runs a multi-job render batch sequentially on a single GPU machine (`gpu1`), splitting work
/// into `go.py`-style ~80s portions guarded by `$TMPDIR/g9/<machine>.lock` (`flock`), skipping
/// existing outputs, resuming any crashed in-flight prompt without duplication, retrying each
/// job up to 3 times, and stopping after 4 consecutive errors.
pub fn run_render_batch_queue(
    workspace_dir: &Path,
    jobs: &[RenderBatchJob],
    cfg: &RenderBatchQueueConfig,
    cancel: Arc<AtomicBool>,
) -> Result<BatchQueueRunReport, String> {
    let max_batch_jobs = validate_policy_batch_limit(jobs.len())?;
    let initial_endpoint = validate_per_job_gpu_gates(workspace_dir, cfg)?;
    let ckpt_path = active_checkpoint_path(workspace_dir, &cfg.machine_name);

    let mut resumed = 0usize;
    let mut completed = 0usize;
    let mut skipped_existing = 0usize;
    let mut failed: Vec<String> = Vec::new();
    let mut remaining: Vec<String> = Vec::new();
    let mut stopped_on_consecutive_errors = false;
    let mut consecutive_errors = 0u32;
    let mut portions_executed = 0usize;

    {
        let _gpu_lock = acquire_batch_lock(cfg)?;
        if let Some(_resumed_out) =
            try_resume_active_checkpoint(workspace_dir, cfg, &initial_endpoint, &ckpt_path, &cancel)?
        {
            resumed += 1;
            completed += 1;
        }
    }

    let mut pending = Vec::new();
    for job in jobs {
        let out_abs = resolve_workspace_path(workspace_dir, &job.out);
        if out_abs.is_file() {
            skipped_existing += 1;
        } else {
            pending.push(job.clone());
        }
    }

    let portions = partition_jobs_into_portions(pending, cfg.portion_budget_secs);
    let mut portion_iter = portions.into_iter().peekable();

    while let Some(portion) = portion_iter.next() {
        if cancel.load(Ordering::SeqCst) || stopped_on_consecutive_errors {
            for j in portion {
                remaining.push(j.out);
            }
            continue;
        }

        let _gpu_lock = acquire_batch_lock(cfg)?;
        portions_executed += 1;

        let mut q: VecDeque<(RenderBatchJob, u32)> =
            portion.into_iter().map(|j| (j, 0u32)).collect();

        while let Some((job, tries)) = q.pop_front() {
            if cancel.load(Ordering::SeqCst) {
                remaining.push(job.out);
                while let Some((rest, _)) = q.pop_front() {
                    remaining.push(rest.out);
                }
                break;
            }
            let out_abs = resolve_workspace_path(workspace_dir, &job.out);
            if out_abs.is_file() {
                skipped_existing += 1;
                continue;
            }

            let t0 = Instant::now();
            let res = run_one_batch_job(workspace_dir, &job, cfg, &ckpt_path, &cancel);
            let all_secs = t0.elapsed().as_secs_f64().round() as u64;

            match res {
                Ok(gen_secs) => {
                    consecutive_errors = 0;
                    completed += 1;
                    append_timing_row(
                        workspace_dir,
                        &json!({
                            "out": job.out,
                            "on": cfg.machine_name,
                            "seconds": gen_secs.round() as u64,
                            "all": all_secs,
                            "left": q.len(),
                            "error": Value::Null,
                        }),
                    );
                }
                Err(err_msg) => {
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
                            "seconds": 0,
                            "all": all_secs,
                            "left": q.len(),
                            "error": err_msg,
                        }),
                    );
                    if next_tries < MAX_BATCH_TRIES_PER_JOB {
                        q.push_back((job, next_tries));
                    } else {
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
        if portion_iter.peek().is_some()
            && !stopped_on_consecutive_errors
            && !cancel.load(Ordering::SeqCst)
            && cfg.portion_release_pause_ms > 0
        {
            thread::sleep(Duration::from_millis(cfg.portion_release_pause_ms));
        }
    }

    Ok(BatchQueueRunReport {
        machine: cfg.machine_name.clone(),
        max_batch_jobs,
        total_jobs: jobs.len(),
        completed,
        resumed,
        skipped_existing,
        failed,
        remaining,
        stopped_on_consecutive_errors,
        portions_executed,
    })
}

fn acquire_batch_lock(cfg: &RenderBatchQueueConfig) -> Result<GpuMachineLock, String> {
    match &cfg.lock_path_override {
        Some(p) => GpuMachineLock::acquire_path(p).map_err(|e| e.to_string()),
        None => GpuMachineLock::acquire_for_machine(&cfg.machine_name).map_err(|e| e.to_string()),
    }
}

fn run_one_batch_job(
    workspace_dir: &Path,
    job: &RenderBatchJob,
    cfg: &RenderBatchQueueConfig,
    ckpt_path: &Path,
    cancel: &AtomicBool,
) -> Result<f64, String> {
    let endpoint = validate_per_job_gpu_gates(workspace_dir, cfg)?;
    let prep = validate_and_prepare_job(
        workspace_dir,
        job,
        Some((&endpoint, &endpoint, cfg.timeouts, cancel)),
    )?;

    let client_pid = uuid_v5(
        &VCUE_JOB_NAMESPACE,
        format!("vcue_batch:{}:{}:{}", cfg.machine_name, job.out, prep.workflow_sha).as_bytes(),
    );
    let mut ckpt = BatchActiveCheckpoint {
        out: job.out.clone(),
        make: job.make.clone(),
        prompt_id: client_pid.clone(),
        endpoint: endpoint.clone(),
        workflow_sha: prep.workflow_sha.clone(),
        prompt: prep.prompt.clone(),
        seed: prep.seed,
        inputs: prep.inputs.clone(),
        role_inputs: prep.role_inputs.clone(),
        shot_id: job.shot_id.clone(),
        tier: job.tier.clone(),
        started_at: now_rfc3339(),
    };
    write_checkpoint(ckpt_path, &ckpt)?;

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
            return Err(e.to_string());
        }
        Err(LivePromptSubmitError::ConnectFailed(m))
        | Err(LivePromptSubmitError::ClientRejected { message: m, .. }) => {
            clear_checkpoint(ckpt_path);
            return Err(m);
        }
        Err(LivePromptSubmitError::CancelledInFlight(m)) => return Err(m),
        Err(LivePromptSubmitError::Uncertain(e)) => return Err(e.to_string()),
    };
    ckpt.prompt_id = server_id.clone();
    write_checkpoint(ckpt_path, &ckpt)?;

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
            return Err(m);
        }
        Err(LivePollError::Cancelled { message, .. }) => {
            // Keep checkpoint on mid-flight stop/kill so resume can collect server_id without duplicate POST!
            return Err(message);
        }
        Err(LivePollError::Uncertain(m)) => return Err(m),
    };

    let recipe = Recipe {
        engine: if job.make.eq_ignore_ascii_case("still") {
            "comfyui:qwen_image_edit_2511".to_string()
        } else {
            "comfyui:minimax_h3".to_string()
        },
        workflow_sha: prep.workflow_sha,
        prompt: prep.prompt,
        seed: prep.seed,
        inputs: prep.inputs,
        role_inputs: prep.role_inputs,
    };
    persist_output_and_register(
        workspace_dir,
        &job.out,
        &job.make,
        &out.bytes,
        prep.expected_media,
        job.shot_id.as_deref(),
        job.tier.as_deref(),
        recipe,
        cancel,
    )?;
    clear_checkpoint(ckpt_path);
    Ok(out.elapsed_seconds.unwrap_or(0.0))
}
