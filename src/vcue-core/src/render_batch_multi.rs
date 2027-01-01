//! Multi-machine GPU batch scheduler (`gpu1` + `local`) ported from `go.py` with full fault
//! isolation, handoff, cross-machine input dependency waiting, and cross-process claim guards.
//!
//! - Each machine resumes its own `work/render_batch_active_<machine>.json` inside its own
//!   worker thread under `$TMPDIR/g9/<machine>.lock` so a locked or down machine never blocks
//!   the surviving machine; unresumed checkpoint jobs stay in `remaining` (never duplicated).
//! - Whenever a machine acquires its lock and detects an active checkpoint, it atomically removes
//!   that output from `pending` and inserts it into `in_flight_outs` BEFORE calling
//!   `try_resume_active_checkpoint`. Before submitting any job, every worker also scans all other
//!   machines' active checkpoints (including sibling machines in `--machine both`) so a fast peer
//!   can never duplicate a job whose checkpoint belongs to a slower or lock-waiting peer.

use crate::render_batch_io::{
    append_timing_row, format_seconds_json, run_one_batch_job_with_persist_retry,
    try_acquire_batch_lock, BatchJobError,
};
pub use crate::render_batch_multi_state::{MachineBatchSummary, MultiMachineBatchReport};
use crate::render_batch_multi_state::{log_multi_err, MultiJobEntry, SharedMultiState, SharedSync};
use crate::render_batch_prepare::{validate_per_job_gpu_gates, validate_policy_batch_limit, with_node_gpu_lock_override};
use crate::render_batch_queue::{RenderBatchQueueConfig, MAX_BATCH_CONSECUTIVE_ERRORS, MAX_BATCH_TRIES_PER_JOB};
use crate::render_batch_resume::{
    active_checkpoint_path, read_checkpoint, scan_other_machine_active_outputs,
    try_resume_active_checkpoint, OutputClaimGuard,
};
use crate::still_image_correction::normalize_lexical_path;
use crate::v4_live_gpu_lock::canonical_node_gpu_stem;
use crate::v4_pipeline_backends::resolve_workspace_path;
use crate::voice_silence_warn::{
    collect_batch_voice_silence_warnings_for_outs, emit_voice_silence_warnings_stderr,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use vcue_job::{RenderBatchJob, DEFAULT_PORTION_BUDGET_SECS};

/// Runs a batch list across multiple GPU machines (e.g. `local` + `gpu1`) concurrently without
/// duplicate submissions. Each machine acquires its own `$TMPDIR/g9/<machine>.lock` (`flock`)
/// and resumes its own checkpoint inside its worker thread; if one machine locks up or stops,
/// the surviving machine continues and finishes remaining work.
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

    let mut normalized_cfgs = Vec::with_capacity(machine_cfgs.len());
    let mut seen_names = BTreeSet::new();
    let mut seen_eps = BTreeSet::new();
    let mut validated_endpoints = Vec::with_capacity(machine_cfgs.len());
    for raw_cfg in machine_cfgs {
        let mut cfg = raw_cfg.clone();
        let ep = validate_per_job_gpu_gates(workspace_dir, &cfg)?;
        cfg.machine_name = canonical_node_gpu_stem(&cfg.target_node_id, cfg.target_gpu_index);
        if !seen_names.insert(cfg.machine_name.clone()) {
            return Err(format!(
                "duplicate machine '{}' in multi-machine batch queue",
                cfg.machine_name
            ));
        }
        if !seen_eps.insert(ep.trim_end_matches('/').to_string()) {
            return Err(format!(
                "duplicate endpoint '{ep}' across machines in multi-machine batch queue"
            ));
        }
        validated_endpoints.push(ep);
        normalized_cfgs.push(cfg);
    }

    // Read-only checkpoint pre-scan (NO locks, NO HTTP) so each worker resumes its own checkpoint
    // in parallel while keeping checkpointed outputs reserved from other machines.
    let mut own_ckpt_by_machine: Vec<Option<(String, PathBuf)>> =
        Vec::with_capacity(normalized_cfgs.len());
    let mut own_ckpt_outs: BTreeSet<PathBuf> = BTreeSet::new();
    let mut resuming_workers = 0usize;
    for cfg in &normalized_cfgs {
        let ckpt_path = active_checkpoint_path(workspace_dir, &cfg.machine_name);
        if ckpt_path.is_file() {
            resuming_workers += 1;
            match read_checkpoint(&ckpt_path) {
                Ok(Some(rec)) => {
                    let norm =
                        normalize_lexical_path(&resolve_workspace_path(workspace_dir, &rec.out));
                    own_ckpt_outs.insert(norm.clone());
                    own_ckpt_by_machine.push(Some((rec.out, norm)));
                }
                _ => own_ckpt_by_machine.push(None),
            }
        } else {
            own_ckpt_by_machine.push(None);
        }
    }

    let exclude_refs: Vec<&str> = normalized_cfgs
        .iter()
        .map(|c| c.machine_name.as_str())
        .collect();
    let external_ckpt_outs = scan_other_machine_active_outputs(workspace_dir, &exclude_refs);

    let mut pending_vec = Vec::new();
    let mut skipped_existing = 0usize;
    let mut unresumed_outs = BTreeSet::new();
    let mut unresumed_remaining = Vec::new();
    for job in jobs {
        let out_norm = normalize_lexical_path(&resolve_workspace_path(workspace_dir, &job.out));
        if own_ckpt_outs.contains(&out_norm) {
            continue;
        }
        if out_norm.is_file() {
            skipped_existing += 1;
        } else if external_ckpt_outs.contains_key(&out_norm) {
            unresumed_outs.insert(out_norm);
            unresumed_remaining.push(job.out.clone());
        } else {
            pending_vec.push(MultiJobEntry {
                job: job.clone(),
                out_norm,
                tries_by_machine: BTreeMap::new(),
                failed_machines: BTreeSet::new(),
                checkpoint_owner: None,
            });
        }
    }
    pending_vec.sort_by_key(|e| !e.job.make.eq_ignore_ascii_case("still"));

    let mut warn_outs = own_ckpt_outs.clone();
    warn_outs.extend(pending_vec.iter().map(|e| e.out_norm.clone()));
    let voice_silence_warnings =
        collect_batch_voice_silence_warnings_for_outs(workspace_dir, jobs, &warn_outs);
    emit_voice_silence_warnings_stderr(&voice_silence_warnings);

    let all_machines: Vec<String> = seen_names.iter().cloned().collect();
    let sync = Arc::new(SharedSync {
        state: Mutex::new(SharedMultiState {
            pending: pending_vec.into(),
            in_flight_outs: own_ckpt_outs,
            failed_outs: BTreeMap::new(),
            unresumed_outs,
            unresumed_remaining,
            claimed_by_other: Vec::new(),
            all_machines,
            healthy_machines: seen_names,
            lock_waiting_machines: BTreeSet::new(),
            busy_workers: 0,
            resuming_workers,
            skipped_existing,
            failed: Vec::new(),
            notes: Vec::new(),
        }),
        cvar: Condvar::new(),
    });

    let all_jobs = Arc::new(jobs.to_vec());
    let mut handles = Vec::with_capacity(normalized_cfgs.len());
    for (idx, cfg) in normalized_cfgs.into_iter().enumerate() {
        let (ws, sync_w, jobs_w, cancel_w) = (
            workspace_dir.to_path_buf(),
            Arc::clone(&sync),
            Arc::clone(&all_jobs),
            Arc::clone(&cancel),
        );
        let (ep, own_ckpt) = (validated_endpoints[idx].clone(), own_ckpt_by_machine[idx].clone());
        handles.push(thread::spawn(move || {
            run_machine_worker(&ws, &jobs_w, cfg, ep, own_ckpt, sync_w, cancel_w)
        }));
    }
    let mut summaries = Vec::with_capacity(handles.len());
    for h in handles {
        summaries.push(
            h.join()
                .map_err(|_| "multi-machine batch worker panicked".to_string())?,
        );
    }
    let mut guard = sync
        .state
        .lock()
        .map_err(|_| "multi-machine batch state mutex poisoned".to_string())?;
    let mut remaining = guard.unresumed_remaining.clone();
    for e in &guard.pending {
        remaining.push(e.job.out.clone());
    }
    let claimed_outs = std::mem::take(&mut guard.claimed_by_other);
    for out in claimed_outs {
        if resolve_workspace_path(workspace_dir, &out).is_file() {
            guard.skipped_existing += 1;
        } else {
            remaining.push(out);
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
        notes: guard.notes.clone(),
        voice_silence_warnings,
        machines: summaries,
    })
}

fn acquire_lock_while(
    cfg: &RenderBatchQueueConfig,
    sync: &SharedSync,
    cancel: &AtomicBool,
    mut should_keep_waiting: impl FnMut() -> bool,
) -> Result<Option<vcue_job::GpuMachineLock>, String> {
    let lock_cfg = with_node_gpu_lock_override(cfg)?;
    let mut marked_waiting = false;
    let res = loop {
        if cancel.load(Ordering::SeqCst) || !should_keep_waiting() {
            break Ok(None);
        }
        match try_acquire_batch_lock(&lock_cfg) {
            Ok(Some(lock)) => break Ok(Some(lock)),
            Ok(None) => {
                if !marked_waiting {
                    marked_waiting = true;
                    if let Ok(mut g) = sync.state.lock() {
                        g.lock_waiting_machines.insert(cfg.machine_name.clone());
                        sync.cvar.notify_all();
                    }
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(e) => break Err(e),
        }
    };
    if marked_waiting {
        if let Ok(mut g) = sync.state.lock() {
            g.lock_waiting_machines.remove(&cfg.machine_name);
            sync.cvar.notify_all();
        }
    }
    res
}

/// Atomically reserve an active checkpoint's output out of `pending` and into `in_flight_outs`
/// BEFORE calling `try_resume_active_checkpoint`, then reconcile the state upon completion.
fn resume_rechecked_checkpoint_locked(
    workspace_dir: &Path,
    all_jobs: &[RenderBatchJob],
    cfg: &RenderBatchQueueConfig,
    endpoint: &str,
    ckpt_path: &Path,
    sync: &SharedSync,
    cancel: &AtomicBool,
    summary: &mut MachineBatchSummary,
) {
    let pre_ckpt = read_checkpoint(ckpt_path).ok().flatten().map(|rec| {
        let norm = normalize_lexical_path(&resolve_workspace_path(workspace_dir, &rec.out));
        (rec.out, norm)
    });
    let mut removed_entry: Option<MultiJobEntry> = None;
    if let Ok(mut g) = sync.state.lock() {
        g.resuming_workers += 1;
        if let Some((_, ref norm)) = pre_ckpt {
            if let Some(pos) = g.pending.iter().position(|e| e.out_norm == *norm) {
                removed_entry = g.pending.remove(pos);
            }
            g.in_flight_outs.insert(norm.clone());
        }
    }

    let resume_res =
        try_resume_active_checkpoint(workspace_dir, all_jobs, cfg, endpoint, ckpt_path, cancel);

    if let Ok(mut g) = sync.state.lock() {
        g.resuming_workers = g.resuming_workers.saturating_sub(1);
        if let Some((_, ref norm)) = pre_ckpt {
            g.in_flight_outs.remove(norm);
        }
        match resume_res {
            Ok((Some(resumed_out), note)) => {
                summary.resumed += 1;
                summary.completed += 1;
                if let Some(n) = note {
                    g.notes.push(format!("{resumed_out}: {n}"));
                }
                let norm =
                    normalize_lexical_path(&resolve_workspace_path(workspace_dir, &resumed_out));
                g.pending.retain(|e| e.out_norm != norm);
                g.in_flight_outs.remove(&norm);
            }
            Ok((None, _)) => {
                if let Some(mut entry) = removed_entry {
                    if entry.out_norm.is_file() {
                        g.skipped_existing += 1;
                    } else {
                        entry.checkpoint_owner = None;
                        g.pending.push_front(entry);
                    }
                }
            }
            Err(err_msg) => {
                summary.fatal_error = Some(err_msg);
                if let Some(entry) = removed_entry {
                    g.unresumed_outs.insert(entry.out_norm);
                    g.unresumed_remaining.push(entry.job.out);
                }
                g.healthy_machines.remove(&cfg.machine_name);
            }
        }
        g.prune_blocked_dependents(workspace_dir);
        sync.cvar.notify_all();
    }
}

fn run_machine_worker(
    workspace_dir: &Path,
    all_jobs: &[RenderBatchJob],
    cfg: RenderBatchQueueConfig,
    endpoint: String,
    own_ckpt_info: Option<(String, PathBuf)>,
    sync: Arc<SharedSync>,
    cancel: Arc<AtomicBool>,
) -> MachineBatchSummary {
    let ckpt_path = active_checkpoint_path(workspace_dir, &cfg.machine_name);
    let mut summary = MachineBatchSummary {
        machine: cfg.machine_name.clone(),
        node_id: cfg.target_node_id.clone(),
        endpoint: endpoint.clone(),
        completed: 0,
        resumed: 0,
        portions_executed: 0,
        stopped_on_consecutive_errors: false,
        fatal_error: None,
    };

    // Phase 1 (per-machine, inside worker thread): resume pre-existing own checkpoint without blocking peers.
    if ckpt_path.is_file() {
        let resume_lock = match acquire_lock_while(&cfg, &sync, &cancel, || true) {
            Ok(Some(l)) => Some(l),
            Ok(None) => None,
            Err(e) => {
                summary.fatal_error = Some(e);
                None
            }
        };
        if let Some(_gpu_lock) = resume_lock {
            let resume_res = try_resume_active_checkpoint(
                workspace_dir,
                all_jobs,
                &cfg,
                &endpoint,
                &ckpt_path,
                &cancel,
            );
            if let Ok(mut g) = sync.state.lock() {
                g.resuming_workers = g.resuming_workers.saturating_sub(1);
                match resume_res {
                    Ok((Some(resumed_out), note)) => {
                        summary.resumed += 1;
                        summary.completed += 1;
                        if let Some(n) = note {
                            g.notes.push(format!("{resumed_out}: {n}"));
                        }
                        let norm = normalize_lexical_path(&resolve_workspace_path(
                            workspace_dir,
                            &resumed_out,
                        ));
                        g.in_flight_outs.remove(&norm);
                        if let Some((_, ref pre_norm)) = own_ckpt_info {
                            g.in_flight_outs.remove(pre_norm);
                        }
                    }
                    Ok((None, _)) => {
                        if let Some((ref out_rel, ref pre_norm)) = own_ckpt_info {
                            g.in_flight_outs.remove(pre_norm);
                            if !pre_norm.is_file() {
                                if let Some(job) = all_jobs.iter().find(|j| {
                                    normalize_lexical_path(&resolve_workspace_path(
                                        workspace_dir,
                                        &j.out,
                                    )) == *pre_norm
                                }) {
                                    g.pending.push_front(MultiJobEntry {
                                        job: job.clone(),
                                        out_norm: pre_norm.clone(),
                                        tries_by_machine: BTreeMap::new(),
                                        failed_machines: BTreeSet::new(),
                                        checkpoint_owner: None,
                                    });
                                } else {
                                    g.unresumed_outs.insert(pre_norm.clone());
                                    g.unresumed_remaining.push(out_rel.clone());
                                }
                            }
                        }
                    }
                    Err(err_msg) => {
                        summary.fatal_error = Some(err_msg);
                        if let Some((ref out_rel, ref pre_norm)) = own_ckpt_info {
                            g.in_flight_outs.remove(pre_norm);
                            g.unresumed_outs.insert(pre_norm.clone());
                            g.unresumed_remaining.push(out_rel.clone());
                        }
                        g.healthy_machines.remove(&cfg.machine_name);
                    }
                }
                g.prune_blocked_dependents(workspace_dir);
                sync.cvar.notify_all();
            }
        } else if let Ok(mut g) = sync.state.lock() {
            g.resuming_workers = g.resuming_workers.saturating_sub(1);
            if let Some((ref out_rel, ref pre_norm)) = own_ckpt_info {
                g.in_flight_outs.remove(pre_norm);
                g.unresumed_outs.insert(pre_norm.clone());
                g.unresumed_remaining.push(out_rel.clone());
            }
            g.healthy_machines.remove(&cfg.machine_name);
            g.prune_blocked_dependents(workspace_dir);
            sync.cvar.notify_all();
        }
        if summary.fatal_error.is_some() || cancel.load(Ordering::SeqCst) {
            return summary;
        }
    }

    let budget = if cfg.portion_budget_secs.is_finite() && cfg.portion_budget_secs > 0.0 {
        cfg.portion_budget_secs
    } else {
        DEFAULT_PORTION_BUDGET_SECS
    };
    let mut consecutive_errors = 0u32;

    loop {
        if cancel.load(Ordering::SeqCst)
            || summary.stopped_on_consecutive_errors
            || summary.fatal_error.is_some()
        {
            break;
        }

        // Wait until there is a pickable job or own checkpoint for this machine, or all work ends.
        let ready_to_lock = {
            let Ok(mut g) = sync.state.lock() else {
                break;
            };
            loop {
                g.prune_blocked_dependents(workspace_dir);
                g.fail_unresolvable_cycles(workspace_dir);
                if cancel.load(Ordering::SeqCst) {
                    break false;
                }
                if ckpt_path.is_file()
                    || g.find_pickable_index(workspace_dir, &cfg.machine_name, None)
                        .is_some()
                {
                    break true;
                }
                if g.pending.is_empty() && g.busy_workers == 0 && g.resuming_workers == 0 {
                    break false;
                }
                if g.busy_workers == 0 && g.resuming_workers == 0 {
                    let any_peer_can_pick = g.healthy_machines.iter().any(|m| {
                        m != &cfg.machine_name
                            && (active_checkpoint_path(workspace_dir, m).is_file()
                                || g.find_pickable_index(workspace_dir, m, None).is_some())
                    });
                    if !any_peer_can_pick {
                        break false;
                    }
                }
                let Ok((ng, _)) = sync.cvar.wait_timeout(g, Duration::from_millis(50)) else {
                    break false;
                };
                g = ng;
            }
        };
        if !ready_to_lock {
            break;
        }

        let gpu_lock = match acquire_lock_while(&cfg, &sync, &cancel, || {
            ckpt_path.is_file()
                || sync
                    .state
                    .lock()
                    .map(|g| {
                        g.find_pickable_index(workspace_dir, &cfg.machine_name, None)
                            .is_some()
                    })
                    .unwrap_or(false)
        }) {
            Ok(Some(l)) => l,
            Ok(None) => continue,
            Err(e) => {
                summary.fatal_error = Some(e);
                break;
            }
        };

        // R40 P1 #1: re-check active checkpoint after EVERY lock acquire, reserving its output
        // out of `pending` and into `in_flight_outs` BEFORE calling `try_resume_active_checkpoint`.
        if ckpt_path.is_file() {
            resume_rechecked_checkpoint_locked(
                workspace_dir,
                all_jobs,
                &cfg,
                &endpoint,
                &ckpt_path,
                &sync,
                &cancel,
                &mut summary,
            );
            if summary.fatal_error.is_some() || cancel.load(Ordering::SeqCst) {
                drop(gpu_lock);
                break;
            }
        }

        let mut portion_make: Option<String> = None;
        let mut portion_cost = 0.0f64;
        let mut portion_started = false;

        loop {
            if cancel.load(Ordering::SeqCst)
                || summary.stopped_on_consecutive_errors
                || summary.fatal_error.is_some()
            {
                break;
            }

            let next_entry = {
                let Ok(mut g) = sync.state.lock() else {
                    break;
                };
                g.prune_blocked_dependents(workspace_dir);
                let idx_opt = g.find_pickable_index(
                    workspace_dir,
                    &cfg.machine_name,
                    portion_make.as_deref(),
                );
                match idx_opt {
                    Some(idx) => {
                        let est = g.pending[idx].job.estimated_cost_secs();
                        if portion_started && portion_cost + est >= budget {
                            None
                        } else {
                            let entry = g.pending.remove(idx).expect("valid pending index");
                            portion_cost += est;
                            if !portion_started {
                                portion_started = true;
                                portion_make = Some(entry.job.make.clone());
                                summary.portions_executed += 1;
                            }
                            g.in_flight_outs.insert(entry.out_norm.clone());
                            g.busy_workers += 1;
                            Some(entry)
                        }
                    }
                    None => None,
                }
            };

            let Some(mut entry) = next_entry else {
                break;
            };
            let release_skipped = |sync: &SharedSync, out_norm: &PathBuf| {
                if let Ok(mut g) = sync.state.lock() {
                    g.in_flight_outs.remove(out_norm);
                    g.busy_workers = g.busy_workers.saturating_sub(1);
                    g.skipped_existing += 1;
                    sync.cvar.notify_all();
                }
            };
            if entry.out_norm.is_file() {
                release_skipped(&sync, &entry.out_norm);
                continue;
            }
            let claim =
                match OutputClaimGuard::try_claim(workspace_dir, &entry.job.out, &cfg.machine_name) {
                    Ok(Some(c)) => c,
                    Ok(None) => {
                        if let Ok(mut g) = sync.state.lock() {
                            g.in_flight_outs.remove(&entry.out_norm);
                            g.busy_workers = g.busy_workers.saturating_sub(1);
                            g.unresumed_outs.insert(entry.out_norm);
                            g.claimed_by_other.push(entry.job.out);
                            g.prune_blocked_dependents(workspace_dir);
                            sync.cvar.notify_all();
                        }
                        continue;
                    }
                    Err(e) => {
                        if let Ok(mut g) = sync.state.lock() {
                            g.in_flight_outs.remove(&entry.out_norm);
                            g.busy_workers = g.busy_workers.saturating_sub(1);
                            g.pending.push_front(entry);
                            sync.cvar.notify_all();
                        }
                        summary.fatal_error = Some(e);
                        break;
                    }
                };
            if entry.out_norm.is_file() {
                drop(claim);
                release_skipped(&sync, &entry.out_norm);
                continue;
            }

            // R40 P1 #2: check ALL other machines' active checkpoints (INCLUDING sibling machines
            // in this `--machine both` run) right before submission so a fast peer can never
            // duplicate a job whose active checkpoint belongs to a slower or lock-waiting machine.
            let other_active =
                scan_other_machine_active_outputs(workspace_dir, &[cfg.machine_name.as_str()]);
            if let Some(owner_machine) = other_active.get(&entry.out_norm) {
                drop(claim);
                if let Ok(mut g) = sync.state.lock() {
                    g.in_flight_outs.remove(&entry.out_norm);
                    g.busy_workers = g.busy_workers.saturating_sub(1);
                    if entry.out_norm.is_file() {
                        g.skipped_existing += 1;
                    } else if g.healthy_machines.contains(owner_machine) {
                        entry.checkpoint_owner = Some(owner_machine.clone());
                        g.pending.push_back(entry);
                    } else {
                        g.unresumed_outs.insert(entry.out_norm);
                        g.unresumed_remaining.push(entry.job.out);
                    }
                    g.prune_blocked_dependents(workspace_dir);
                    sync.cvar.notify_all();
                }
                continue;
            }

            let t0 = Instant::now();
            let res = run_one_batch_job_with_persist_retry(
                workspace_dir,
                &entry.job,
                all_jobs,
                &cfg,
                &endpoint,
                &ckpt_path,
                &entry.out_norm,
                &cancel,
            );
            drop(claim);
            let all_secs = t0.elapsed().as_secs_f64().round() as u64;

            let mut should_sleep_retry = false;
            if let Ok(mut g) = sync.state.lock() {
                g.in_flight_outs.remove(&entry.out_norm);
                g.busy_workers = g.busy_workers.saturating_sub(1);
                let left_cnt = g.pending.len();

                match res {
                    Ok((gen_secs, note)) => {
                        consecutive_errors = 0;
                        summary.completed += 1;
                        if let Some(n) = note {
                            g.notes.push(format!("{}: {n}", entry.job.out));
                        }
                        append_timing_row(
                            workspace_dir,
                            &json!({
                                "out": entry.job.out, "on": cfg.machine_name,
                                "seconds": format_seconds_json(gen_secs),
                                "all": all_secs, "left": left_cnt, "error": Value::Null,
                            }),
                        );
                    }
                    Err(BatchJobError::PersistRetryable(err_msg))
                    | Err(BatchJobError::Uncertain(err_msg)) => {
                        log_multi_err(
                            workspace_dir,
                            &entry.job.out,
                            &cfg.machine_name,
                            all_secs,
                            left_cnt,
                            &err_msg,
                        );
                        g.unresumed_outs.insert(entry.out_norm);
                        g.unresumed_remaining.push(entry.job.out.clone());
                        g.healthy_machines.remove(&cfg.machine_name);
                        summary.fatal_error = Some(format!(
                            "machine '{}' stopped fail-closed on uncertain state for '{}': {err_msg}",
                            cfg.machine_name, entry.job.out
                        ));
                    }
                    Err(BatchJobError::RegisterFailed(err_msg)) => {
                        log_multi_err(
                            workspace_dir,
                            &entry.job.out,
                            &cfg.machine_name,
                            all_secs,
                            left_cnt,
                            &err_msg,
                        );
                        g.failed_outs.insert(entry.out_norm, err_msg.clone());
                        g.failed.push(entry.job.out);
                        g.healthy_machines.remove(&cfg.machine_name);
                        summary.fatal_error = Some(err_msg);
                    }
                    Err(BatchJobError::Permanent(err_msg)) => {
                        consecutive_errors += 1;
                        log_multi_err(
                            workspace_dir,
                            &entry.job.out,
                            &cfg.machine_name,
                            all_secs,
                            left_cnt,
                            &err_msg,
                        );
                        g.failed_outs.insert(entry.out_norm, err_msg);
                        g.failed.push(entry.job.out);
                        if consecutive_errors >= MAX_BATCH_CONSECUTIVE_ERRORS {
                            summary.stopped_on_consecutive_errors = true;
                            g.healthy_machines.remove(&cfg.machine_name);
                        }
                    }
                    Err(BatchJobError::Retryable(err_msg)) => {
                        consecutive_errors += 1;
                        let my_tries = entry
                            .tries_by_machine
                            .entry(cfg.machine_name.clone())
                            .or_insert(0);
                        *my_tries += 1;
                        let my_tries_val = *my_tries;
                        entry.failed_machines.insert(cfg.machine_name.clone());
                        log_multi_err(
                            workspace_dir,
                            &entry.job.out,
                            &cfg.machine_name,
                            all_secs,
                            left_cnt,
                            &err_msg,
                        );
                        if consecutive_errors >= MAX_BATCH_CONSECUTIVE_ERRORS {
                            summary.stopped_on_consecutive_errors = true;
                            g.healthy_machines.remove(&cfg.machine_name);
                        }
                        let can_retry_somewhere = g.healthy_machines.iter().any(|m| {
                            *entry.tries_by_machine.get(m).unwrap_or(&0) < MAX_BATCH_TRIES_PER_JOB
                        });
                        if can_retry_somewhere
                            || (!summary.stopped_on_consecutive_errors
                                && my_tries_val < MAX_BATCH_TRIES_PER_JOB)
                        {
                            g.pending.push_back(entry);
                            should_sleep_retry = !summary.stopped_on_consecutive_errors;
                        } else {
                            g.failed_outs.insert(entry.out_norm, err_msg);
                            g.failed.push(entry.job.out);
                        }
                    }
                }
                g.prune_blocked_dependents(workspace_dir);
                sync.cvar.notify_all();
            }

            if should_sleep_retry && cfg.retry_delay_ms > 0 {
                thread::sleep(Duration::from_millis(cfg.retry_delay_ms));
            }
        }

        drop(gpu_lock);
        let more_work = ckpt_path.is_file()
            || sync
                .state
                .lock()
                .map(|g| {
                    g.find_pickable_index(workspace_dir, &cfg.machine_name, None)
                        .is_some()
                })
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

    if let Ok(mut g) = sync.state.lock() {
        g.healthy_machines.remove(&cfg.machine_name);
        g.prune_blocked_dependents(workspace_dir);
        sync.cvar.notify_all();
    }
    summary
}
