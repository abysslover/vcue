//! Shared scheduler state and eligibility logic for multi-machine GPU batch queues (`gpu1` + `local`).

use crate::render_batch_io::append_timing_row;
use crate::render_batch_prepare::job_input_paths;
use crate::render_batch_queue::MAX_BATCH_TRIES_PER_JOB;
use crate::render_batch_resume::{
    active_checkpoint_path, scan_other_machine_active_outputs, OutputClaimGuard,
};
use crate::voice_silence_warn::VoiceSilenceWarning;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use vcue_job::RenderBatchJob;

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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MultiMachineBatchReport {
    pub max_batch_jobs: usize,
    pub total_jobs: usize,
    pub completed: usize,
    pub resumed: usize,
    pub skipped_existing: usize,
    pub failed: Vec<String>,
    pub remaining: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub voice_silence_warnings: Vec<VoiceSilenceWarning>,
    pub machines: Vec<MachineBatchSummary>,
}

#[derive(Clone)]
pub(crate) struct MultiJobEntry {
    pub job: RenderBatchJob,
    pub out_norm: PathBuf,
    pub tries_by_machine: BTreeMap<String, u32>,
    pub failed_machines: BTreeSet<String>,
    /// When another machine currently owns an active `render_batch_active_<machine>.json`
    /// checkpoint for `out_norm`, only that owner machine may resume it (never duplicate on peers).
    pub checkpoint_owner: Option<String>,
}

pub(crate) struct SharedMultiState {
    pub pending: VecDeque<MultiJobEntry>,
    pub in_flight_outs: BTreeSet<PathBuf>,
    pub failed_outs: BTreeMap<PathBuf, String>,
    pub unresumed_outs: BTreeSet<PathBuf>,
    pub unresumed_remaining: Vec<String>,
    pub claimed_by_other: Vec<String>,
    pub all_machines: Vec<String>,
    pub healthy_machines: BTreeSet<String>,
    pub lock_waiting_machines: BTreeSet<String>,
    pub busy_workers: usize,
    pub resuming_workers: usize,
    pub skipped_existing: usize,
    pub failed: Vec<String>,
    pub notes: Vec<String>,
}

pub(crate) struct SharedSync {
    pub state: Mutex<SharedMultiState>,
    pub cvar: Condvar,
}

pub(crate) fn log_multi_err(
    workspace_dir: &Path,
    out: &str,
    on: &str,
    all_secs: u64,
    left: usize,
    err: &str,
) {
    append_timing_row(
        workspace_dir,
        &json!({ "out": out, "on": on, "seconds": Value::Null, "all": all_secs, "left": left, "error": err }),
    );
}

impl SharedMultiState {
    pub fn pending_and_inflight_outs(&self) -> BTreeSet<PathBuf> {
        let mut set = self.in_flight_outs.clone();
        for e in &self.pending {
            set.insert(e.out_norm.clone());
        }
        set
    }

    /// Propagate failed or externally/unresumed prerequisite inputs to dependent pending jobs,
    /// and resolve `checkpoint_owner`-deferred entries whose owner finished or died.
    pub fn prune_blocked_dependents(&mut self, workspace_dir: &Path) -> bool {
        let excl: Vec<&str> = self.all_machines.iter().map(String::as_str).collect();
        let ext_active = scan_other_machine_active_outputs(workspace_dir, &excl);
        let mut changed_any = false;
        loop {
            let mut changed = false;
            let mut next = VecDeque::with_capacity(self.pending.len());
            while let Some(mut entry) = self.pending.pop_front() {
                if let Some(owner) = entry.checkpoint_owner.clone() {
                    if entry.out_norm.is_file() {
                        self.skipped_existing += 1;
                        changed = true;
                        continue;
                    }
                    let ckpt_still_exists = active_checkpoint_path(workspace_dir, &owner).is_file();
                    if !ckpt_still_exists {
                        entry.checkpoint_owner = None;
                        changed = true;
                    } else if !self.healthy_machines.contains(&owner) {
                        self.unresumed_outs.insert(entry.out_norm);
                        self.unresumed_remaining.push(entry.job.out);
                        changed = true;
                        continue;
                    }
                }
                let inputs = job_input_paths(workspace_dir, &entry.job);
                if let Some((dep_p, reason)) = inputs.iter().find_map(|p| {
                    (!p.is_file())
                        .then(|| self.failed_outs.get(p).map(|r| (p.display().to_string(), r.clone())))
                        .flatten()
                }) {
                    let err_msg = format!("input '{dep_p}' failed: {reason}");
                    log_multi_err(
                        workspace_dir,
                        &entry.job.out,
                        "scheduler",
                        0,
                        self.pending.len(),
                        &err_msg,
                    );
                    self.failed_outs.insert(entry.out_norm, err_msg);
                    self.failed.push(entry.job.out);
                    changed = true;
                    continue;
                }
                let blocked_ext = inputs.iter().any(|p| {
                    !p.is_file()
                        && (self.unresumed_outs.contains(p)
                            || (!self.in_flight_outs.contains(p)
                                && (ext_active.contains_key(p)
                                    || OutputClaimGuard::is_claimed_by_other(workspace_dir, p))))
                });
                if blocked_ext {
                    self.unresumed_outs.insert(entry.out_norm);
                    self.unresumed_remaining.push(entry.job.out);
                    changed = true;
                    continue;
                }
                next.push_back(entry);
            }
            self.pending = next;
            if changed {
                changed_any = true;
            } else {
                break;
            }
        }
        changed_any
    }

    pub fn is_entry_eligible_for_machine(
        &self,
        workspace_dir: &Path,
        entry: &MultiJobEntry,
        machine: &str,
        live_outs: &BTreeSet<PathBuf>,
    ) -> bool {
        if let Some(owner) = entry.checkpoint_owner.as_deref() {
            if owner != machine {
                return false;
            }
        }
        let waiting_dep = job_input_paths(workspace_dir, &entry.job)
            .into_iter()
            .any(|p| !p.is_file() && p != entry.out_norm && live_outs.contains(&p));
        if waiting_dep {
            return false;
        }
        if *entry.tries_by_machine.get(machine).unwrap_or(&0) >= MAX_BATCH_TRIES_PER_JOB {
            return false;
        }
        if entry.failed_machines.contains(machine) {
            let another_available_untried = self.healthy_machines.iter().any(|m| {
                m != machine
                    && !entry.failed_machines.contains(m)
                    && !self.lock_waiting_machines.contains(m)
            });
            if another_available_untried {
                return false;
            }
        }
        true
    }

    pub fn find_pickable_index(
        &self,
        workspace_dir: &Path,
        machine: &str,
        preferred_make: Option<&str>,
    ) -> Option<usize> {
        let live_outs = self.pending_and_inflight_outs();
        if let Some(mk) = preferred_make {
            return self.pending.iter().position(|e| {
                e.job.make.eq_ignore_ascii_case(mk)
                    && self.is_entry_eligible_for_machine(workspace_dir, e, machine, &live_outs)
            });
        }
        self.pending
            .iter()
            .position(|e| {
                e.job.make.eq_ignore_ascii_case("still")
                    && self.is_entry_eligible_for_machine(workspace_dir, e, machine, &live_outs)
            })
            .or_else(|| {
                self.pending.iter().position(|e| {
                    self.is_entry_eligible_for_machine(workspace_dir, e, machine, &live_outs)
                })
            })
    }

    pub fn fail_unresolvable_cycles(&mut self, workspace_dir: &Path) {
        if self.busy_workers > 0 || self.resuming_workers > 0 || self.pending.is_empty() {
            return;
        }
        let live_outs = self.pending_and_inflight_outs();
        let any_eligible = self.healthy_machines.iter().any(|m| {
            active_checkpoint_path(workspace_dir, m).is_file()
                || self
                    .pending
                    .iter()
                    .any(|e| self.is_entry_eligible_for_machine(workspace_dir, e, m, &live_outs))
        });
        if any_eligible {
            return;
        }
        while let Some(entry) = self.pending.pop_front() {
            let err_msg = "cyclic or unresolvable dependency among queued jobs".to_string();
            log_multi_err(
                workspace_dir,
                &entry.job.out,
                "scheduler",
                0,
                self.pending.len(),
                &err_msg,
            );
            self.failed_outs.insert(entry.out_norm, err_msg);
            self.failed.push(entry.job.out);
        }
    }
}
