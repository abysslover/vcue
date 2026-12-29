//! Multi-machine GPU batch scheduler (`gpu1` + `local`) ported from `go.py`.
//!
//! Coordinates two independent GPU machines sharing a single ~80s portion queue:
//! - Each machine guards its own GPU with `$TMPDIR/g9/<machine>.lock` (`gpu1.lock` /
//!   `local.lock`) via OS `flock` and its own crash-safe checkpoint
//!   (`work/render_batch_active_<machine>.json`).
//! - Portions are popped atomically under a shared mutex so two machines never submit the same
//!   job twice.
//! - If one machine stops (e.g. 4 consecutive errors or server down), its remaining unsubmitted
//!   jobs return to the shared queue so the other healthy machine continues and finishes the
//!   batch.

use crate::render_batch_prepare::{
    job_waits_for_queued_output, validate_per_job_gpu_gates, validate_policy_batch_limit,
};
use crate::render_batch_queue::{
    acquire_batch_lock, append_timing_row, format_seconds_json, run_one_batch_job, BatchJobError,
    RenderBatchQueueConfig, MAX_BATCH_CONSECUTIVE_ERRORS, MAX_BATCH_TRIES_PER_JOB,
};
use crate::render_batch_resume::{active_checkpoint_path, try_resume_active_checkpoint};
use crate::still_image_correction::normalize_lexical_path;
use crate::v4_pipeline_backends::resolve_workspace_path;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use vcue_job::{partition_jobs_into_portions, RenderBatchJob};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineBatchSummary {
    pub machine: String,
    pub node_id: String,
    pub endpoint: String,
    pub completed: usize,
    pub resumed: usize,
    pub portions_executed: usize,
    pub stopped_on_consecutive_errors: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fatal_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiMachineBatchReport {
    pub max_batch_jobs: usize,
    pub total_jobs: usize,
    pub completed: usize,
    pub resumed: usize,
    pub skipped_existing: usize,
    pub failed: Vec<String>,
    pub remaining: Vec<String>,
    pub machines: Vec<MachineBatchSummary>,
}

struct SharedMultiState {
    portions: VecDeque<Vec<(RenderBatchJob, u32)>>,
    skipped_existing: usize,
    failed: Vec<String>,
}

/// Runs a batch list across multiple GPU machines (e.g. `local` + `gpu1`) concurrently without
/// duplicate submissions. Each machine acquires its own `$TMPDIR/g9/<machine>.lock` (`flock`)
/// per ~80s portion; if one machine stops, its remaining unsubmitted jobs return to the shared
/// queue so the surviving machine completes them.
pub fn run_render_batch_queue_multi(
    workspace_dir: &Path,
    jobs: &[RenderBatchJob],
    machine_cfgs: &[RenderBatchQueueConfig],
    cancel: Arc<AtomicBool>,
) -> Result<MultiMachineBatchReport, String> {
    if machine_cfgs.is_empty() {
        return Err("render-batch-queue multi-machine run requires at least one machine".into());
    }
    let max_batch_jobs = validate_policy_batch_limit(jobs.len())?;

    let mut seen_names = BTreeSet::new();
    let mut validated_endpoints = Vec::with_capacity(machine_cfgs.len());
    for cfg in machine_cfgs {
        if !seen_names.insert(cfg.machine_name.clone()) {
            return Err(format!(
                "duplicate machine '{}' in multi-machine batch queue",
                cfg.machine_name
            ));
        }
        let ep = validate_per_job_gpu_gates(workspace_dir, cfg)?;
        validated_endpoints.push(ep);
    }

    // Phase 1: crash-safe resume on each machine under its own <machine>.lock
    let mut resumed_outs: BTreeSet<PathBuf> = BTreeSet::new();
    let mut resumed_per_machine = vec![0usize; machine_cfgs.len()];
    for (idx, cfg) in machine_cfgs.iter().enumerate() {
        let ckpt_path = active_checkpoint_path(workspace_dir, &cfg.machine_name);
        let _gpu_lock = acquire_batch_lock(cfg)?;
        if let Some(resumed_out) = try_resume_active_checkpoint(
            workspace_dir,
            jobs,
            cfg,
            &validated_endpoints[idx],
            &ckpt_path,
            &cancel,
        )? {
            resumed_per_machine[idx] += 1;
            resumed_outs.insert(normalize_lexical_path(&resolve_workspace_path(
                workspace_dir,
                &resumed_out,
            )));
        }
    }

    // Phase 2: build pending list excluding resumed & existing outputs, then partition
    let mut pending = Vec::new();
    let mut skipped_existing = 0usize;
    for job in jobs {
        let out_abs = normalize_lexical_path(&resolve_workspace_path(workspace_dir, &job.out));
        if resumed_outs.contains(&out_abs) {
            continue;
        }
        if out_abs.is_file() {
            skipped_existing += 1;
        } else {
            pending.push(job.clone());
        }
    }
    let budget = machine_cfgs[0].portion_budget_secs;
    let portions: VecDeque<Vec<(RenderBatchJob, u32)>> =
        partition_jobs_into_portions(pending, budget)
            .into_iter()
            .map(|p| p.into_iter().map(|j| (j, 0u32)).collect())
            .collect();

    let shared = Arc::new(Mutex::new(SharedMultiState {
        portions,
        skipped_existing,
        failed: Vec::new(),
    }));

    // Phase 3: spawn one worker thread per machine (matches go.py)
    let multi_machine = machine_cfgs.len() > 1;
    let mut handles = Vec::with_capacity(machine_cfgs.len());
    for (idx, cfg) in machine_cfgs.iter().cloned().enumerate() {
        let ws = workspace_dir.to_path_buf();
        let sh = Arc::clone(&shared);
        let cancel_w = Arc::clone(&cancel);
        let ep = validated_endpoints[idx].clone();
        let initial_resumed = resumed_per_machine[idx];
        handles.push(thread::spawn(move || {
            run_machine_worker(&ws, cfg, ep, initial_resumed, multi_machine, sh, cancel_w)
        }));
    }

    let mut summaries = Vec::with_capacity(handles.len());
    for h in handles {
        let summary = h
            .join()
            .map_err(|_| "multi-machine batch worker panicked".to_string())?;
        summaries.push(summary);
    }

    let guard = shared
        .lock()
        .map_err(|_| "multi-machine batch state mutex poisoned".to_string())?;
    let mut remaining = Vec::new();
    for p in &guard.portions {
        for (j, _) in p {
            remaining.push(j.out.clone());
        }
    }
    let total_resumed: usize = summaries.iter().map(|m| m.resumed).sum();
    let total_completed: usize = summaries.iter().map(|m| m.completed).sum();

    Ok(MultiMachineBatchReport {
        max_batch_jobs,
        total_jobs: jobs.len(),
        completed: total_completed,
        resumed: total_resumed,
        skipped_existing: guard.skipped_existing,
        failed: guard.failed.clone(),
        remaining,
        machines: summaries,
    })
}

fn return_unsubmitted_to_shared(
    shared: &Arc<Mutex<SharedMultiState>>,
    q: &mut VecDeque<(RenderBatchJob, u32)>,
) {
    if q.is_empty() {
        return;
    }
    let rest: Vec<(RenderBatchJob, u32)> = q.drain(..).collect();
    if let Ok(mut g) = shared.lock() {
        g.portions.push_front(rest);
    }
}

fn run_machine_worker(
    workspace_dir: &Path,
    cfg: RenderBatchQueueConfig,
    endpoint: String,
    initial_resumed: usize,
    multi_machine: bool,
    shared: Arc<Mutex<SharedMultiState>>,
    cancel: Arc<AtomicBool>,
) -> MachineBatchSummary {
    let ckpt_path = active_checkpoint_path(workspace_dir, &cfg.machine_name);
    let mut summary = MachineBatchSummary {
        machine: cfg.machine_name.clone(),
        node_id: cfg.target_node_id.clone(),
        endpoint,
        completed: initial_resumed,
        resumed: initial_resumed,
        portions_executed: 0,
        stopped_on_consecutive_errors: false,
        fatal_error: None,
    };
    let mut consecutive_errors = 0u32;

    loop {
        if cancel.load(Ordering::SeqCst)
            || summary.stopped_on_consecutive_errors
            || summary.fatal_error.is_some()
        {
            break;
        }
        let has_work = shared
            .lock()
            .map(|g| !g.portions.is_empty())
            .unwrap_or(false);
        if !has_work {
            break;
        }

        let gpu_lock = match acquire_batch_lock(&cfg) {
            Ok(l) => l,
            Err(e) => {
                summary.fatal_error = Some(e);
                break;
            }
        };

        let next_portion = shared.lock().ok().and_then(|mut g| g.portions.pop_front());
        let Some(portion) = next_portion else {
            drop(gpu_lock);
            break;
        };

        summary.portions_executed += 1;
        let mut q: VecDeque<(RenderBatchJob, u32)> = portion.into_iter().collect();
        let mut consecutive_deferrals = 0usize;

        while let Some((job, tries)) = q.pop_front() {
            if cancel.load(Ordering::SeqCst) {
                q.push_front((job, tries));
                return_unsubmitted_to_shared(&shared, &mut q);
                break;
            }
            let out_abs = resolve_workspace_path(workspace_dir, &job.out);
            if out_abs.is_file() {
                if let Ok(mut g) = shared.lock() {
                    g.skipped_existing += 1;
                }
                consecutive_deferrals = 0;
                continue;
            }

            let queued_outs: BTreeSet<PathBuf> = q
                .iter()
                .map(|(j, _)| normalize_lexical_path(&resolve_workspace_path(workspace_dir, &j.out)))
                .collect();
            if consecutive_deferrals <= q.len()
                && job_waits_for_queued_output(workspace_dir, &job, &queued_outs)
            {
                q.push_back((job, tries));
                consecutive_deferrals += 1;
                continue;
            }
            consecutive_deferrals = 0;

            let t0 = Instant::now();
            let res = run_one_batch_job(workspace_dir, &job, &cfg, &ckpt_path, &cancel);
            let all_secs = t0.elapsed().as_secs_f64().round() as u64;

            match res {
                Ok(gen_secs) => {
                    consecutive_errors = 0;
                    summary.completed += 1;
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
                Err(BatchJobError::Uncertain(err_msg)) => {
                    append_timing_row(
                        workspace_dir,
                        &json!({
                            "out": job.out, "on": cfg.machine_name,
                            "seconds": Value::Null, "all": all_secs, "left": q.len(), "error": err_msg,
                        }),
                    );
                    // Keep checkpoint for THIS uncertain job (never duplicate it on the other
                    // machine!), but hand all remaining unsubmitted jobs back to the shared queue.
                    return_unsubmitted_to_shared(&shared, &mut q);
                    summary.fatal_error = Some(format!(
                        "machine '{}' stopped fail-closed on uncertain state for '{}': {err_msg}",
                        cfg.machine_name, job.out
                    ));
                    break;
                }
                Err(BatchJobError::RegisterFailed(err_msg)) => {
                    append_timing_row(
                        workspace_dir,
                        &json!({
                            "out": job.out, "on": cfg.machine_name,
                            "seconds": Value::Null, "all": all_secs, "left": q.len(), "error": err_msg,
                        }),
                    );
                    if let Ok(mut g) = shared.lock() {
                        g.failed.push(job.out.clone());
                    }
                    return_unsubmitted_to_shared(&shared, &mut q);
                    summary.fatal_error = Some(err_msg);
                    break;
                }
                Err(BatchJobError::Permanent(err_msg)) => {
                    consecutive_errors += 1;
                    append_timing_row(
                        workspace_dir,
                        &json!({
                            "out": job.out, "on": cfg.machine_name,
                            "seconds": Value::Null, "all": all_secs, "left": q.len(), "error": err_msg,
                        }),
                    );
                    if let Ok(mut g) = shared.lock() {
                        g.failed.push(job.out);
                    }
                    if consecutive_errors >= MAX_BATCH_CONSECUTIVE_ERRORS {
                        summary.stopped_on_consecutive_errors = true;
                        return_unsubmitted_to_shared(&shared, &mut q);
                        break;
                    }
                }
                Err(BatchJobError::Retryable(err_msg)) => {
                    consecutive_errors += 1;
                    let next_tries = tries + 1;
                    append_timing_row(
                        workspace_dir,
                        &json!({
                            "out": job.out, "on": cfg.machine_name,
                            "seconds": Value::Null, "all": all_secs, "left": q.len(), "error": err_msg,
                        }),
                    );
                    if next_tries < MAX_BATCH_TRIES_PER_JOB {
                        if multi_machine && q.is_empty() {
                            if let Ok(mut g) = shared.lock() {
                                g.portions.push_back(vec![(job, next_tries)]);
                            }
                        } else {
                            q.push_back((job, next_tries));
                        }
                    } else if let Ok(mut g) = shared.lock() {
                        g.failed.push(job.out);
                    }
                    if consecutive_errors >= MAX_BATCH_CONSECUTIVE_ERRORS {
                        summary.stopped_on_consecutive_errors = true;
                        return_unsubmitted_to_shared(&shared, &mut q);
                        break;
                    }
                    if cfg.retry_delay_ms > 0 {
                        thread::sleep(Duration::from_millis(cfg.retry_delay_ms));
                    }
                }
            }
        }

        drop(gpu_lock);
        let more_work = shared
            .lock()
            .map(|g| !g.portions.is_empty())
            .unwrap_or(false);
        if more_work
            && !summary.stopped_on_consecutive_errors
            && summary.fatal_error.is_none()
            && !cancel.load(Ordering::SeqCst)
            && cfg.portion_release_pause_ms > 0
        {
            thread::sleep(Duration::from_millis(cfg.portion_release_pause_ms));
        }
    }

    summary
}
