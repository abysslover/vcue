//! Crash-safe checkpoint persistence and fail-closed resume logic for
//! [`crate::render_batch_queue`].

use crate::render_batch_io::{
    persist_validated_output_file, register_output_in_project, PersistBatchOutput,
};
use crate::render_batch_prepare::validate_and_prepare_job;
use crate::render_batch_queue::RenderBatchQueueConfig;
use crate::still_image_correction::normalize_lexical_path;
use crate::v4_live_gpu_lock::{
    canonical_node_gpu_stem, try_acquire_node_gpu_lock, validate_live_media_file, WorkspaceLiveLock,
};
use crate::v4_pipeline_backends::resolve_workspace_path;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use vcue_job::{
    canonical_gpu_machine_name, ExpectedMediaKind, GpuMachineLock, JobError, LiveComfyAdapter,
    LivePollError, RenderBatchJob,
};
use vcue_model::{load_json, save_json_atomic, sha256_bytes, FileRef, Recipe, RoleBoundInput};

pub(crate) const STAGE_SUBMISSION_UNCERTAIN: &str = "submission_uncertain";
pub(crate) const STAGE_SUBMISSION_CONFIRMED: &str = "submission_confirmed";
pub(crate) const STAGE_OUTPUT_WRITTEN_PENDING_REGISTER: &str = "output_written_pending_register";
pub(crate) const BATCH_DISCARD_HINT: &str = "run with the original job list or clear the checkpoint with: vcue render-batch-queue --discard-active --confirm-single-click";

fn default_select_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct BatchActiveCheckpoint {
    pub out: String,
    pub make: String,
    pub prompt_id: String,
    pub endpoint: String,
    pub workflow_sha: String,
    pub prompt: String,
    pub seed: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<u32>,
    pub inputs: Vec<FileRef>,
    #[serde(default)]
    pub role_inputs: Vec<RoleBoundInput>,
    pub shot_id: Option<String>,
    pub tier: Option<String>,
    #[serde(default = "default_select_true")]
    pub select: bool,
    pub started_at: String,
    #[serde(default)]
    pub stage: String,
}

pub(crate) fn active_checkpoint_path(workspace_dir: &Path, machine: &str) -> PathBuf {
    let clean = canonical_gpu_machine_name(machine);
    workspace_dir
        .join("work")
        .join(format!("render_batch_active_{clean}.json"))
}

/// Scans `work/render_batch_active_*.json` owned by machines OTHER than `exclude_machines`
/// (canonicalized) and returns normalized output path -> owner machine stem.
pub(crate) fn scan_other_machine_active_outputs(
    workspace_dir: &Path,
    exclude_machines: &[&str],
) -> BTreeMap<PathBuf, String> {
    let excluded: Vec<String> = exclude_machines
        .iter()
        .map(|m| canonical_gpu_machine_name(m))
        .collect();
    let mut owners = BTreeMap::new();
    let work_dir = workspace_dir.join("work");
    let Ok(rd) = fs::read_dir(&work_dir) else {
        return owners;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(rest) = name.strip_prefix("render_batch_active_") else {
            continue;
        };
        let Some(stem) = rest.strip_suffix(".json") else {
            continue;
        };
        if stem.contains(".corrupt_") {
            continue;
        }
        let owner = canonical_gpu_machine_name(stem);
        if excluded.iter().any(|e| e == &owner) {
            continue;
        }
        if let Ok(ckpt) = load_json::<BatchActiveCheckpoint>(&path) {
            let out_norm =
                normalize_lexical_path(&resolve_workspace_path(workspace_dir, &ckpt.out));
            if !out_norm.is_file() {
                owners.insert(out_norm, owner);
            }
        }
    }
    owners
}

/// Cross-process per-output exclusive `flock` guard under `work/render_batch_claims/<hash>.lock`
/// preventing two separate `vcue render-batch-queue` processes (e.g. `--machine local` and
/// `--machine gpu1`) from submitting the same output path simultaneously.
pub(crate) struct OutputClaimGuard {
    _lock: GpuMachineLock,
}

impl OutputClaimGuard {
    fn claim_lock_path(workspace_dir: &Path, out_norm: &Path) -> PathBuf {
        let digest = sha256_bytes(out_norm.to_string_lossy().as_bytes());
        workspace_dir
            .join("work")
            .join("render_batch_claims")
            .join(format!("{}.lock", &digest[..16]))
    }

    /// Returns `true` if another process currently holds the per-output claim lock for `out_norm`.
    pub(crate) fn is_claimed_by_other(workspace_dir: &Path, out_norm: &Path) -> bool {
        let lock_path = Self::claim_lock_path(workspace_dir, out_norm);
        if !lock_path.exists() {
            return false;
        }
        matches!(GpuMachineLock::try_acquire_path(&lock_path), Err(JobError::Task(_)))
    }

    pub(crate) fn try_claim(
        workspace_dir: &Path,
        out_rel: &str,
        machine: &str,
    ) -> Result<Option<Self>, String> {
        let out_norm = normalize_lexical_path(&resolve_workspace_path(workspace_dir, out_rel));
        let lock_path = Self::claim_lock_path(workspace_dir, &out_norm);
        match GpuMachineLock::try_acquire_path(&lock_path) {
            Ok(lock) => {
                let meta = json!({
                    "machine": canonical_gpu_machine_name(machine),
                    "out": out_rel,
                    "pid": std::process::id(),
                });
                let _ = fs::write(&lock_path, format!("{meta}\n"));
                Ok(Some(Self { _lock: lock }))
            }
            Err(JobError::Task(_)) => Ok(None),
            Err(e) => Err(format!("claim output '{}': {e}", out_rel)),
        }
    }
}

/// Returns `true` if `work/render_batch_active_<machine>.json` currently exists.
pub fn inspect_batch_active_checkpoint(workspace_dir: &Path, machine: &str) -> Result<bool, String> {
    Ok(active_checkpoint_path(workspace_dir, machine).is_file())
}

fn discard_one_checkpoint_unlocked(
    workspace_dir: &Path,
    machine: &str,
) -> Result<(bool, Option<PathBuf>), String> {
    let clean = canonical_gpu_machine_name(machine);
    let path = active_checkpoint_path(workspace_dir, &clean);
    if !path.is_file() {
        return Ok((false, None));
    }
    if load_json::<BatchActiveCheckpoint>(&path).is_err() {
        let pid = std::process::id();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let work_dir = workspace_dir.join("work");
        let mut seq = 0u32;
        let backup = loop {
            let name = if seq == 0 {
                format!("render_batch_active_{clean}.corrupt_{pid}_{nanos}.json")
            } else {
                format!("render_batch_active_{clean}.corrupt_{pid}_{nanos}_{seq}.json")
            };
            let cand = work_dir.join(name);
            if !cand.exists() {
                break cand;
            }
            seq = seq.saturating_add(1);
        };
        fs::rename(&path, &backup).map_err(|e| {
            format!(
                "preserve corrupt batch checkpoint {} -> {}: {e}",
                path.display(),
                backup.display()
            )
        })?;
        return Ok((true, Some(backup)));
    }
    clear_checkpoint(&path);
    Ok((true, None))
}

/// Explicitly discards `work/render_batch_active_<machine>.json` ONLY when
/// `explicit_user_confirmed == true`. Never removes any already-created output files.
/// If the checkpoint file is empty or corrupt JSON (so its `prompt_id` cannot be read), it is
/// moved to a unique backup file under `work/` instead of being deleted, and returns
/// `Ok((true, Some(backup_path)))`.
pub fn discard_batch_active_checkpoint(
    workspace_dir: &Path,
    machine: &str,
    explicit_user_confirmed: bool,
) -> Result<(bool, Option<PathBuf>), String> {
    if !explicit_user_confirmed {
        return Err(
            "discard active batch checkpoint refused: explicit --confirm-single-click flag is required"
                .to_string(),
        );
    }
    let clean = canonical_gpu_machine_name(machine);
    let _live_lock = WorkspaceLiveLock::try_acquire(workspace_dir)?;
    let _gpu_lock = GpuMachineLock::try_acquire_for_machine(&clean)
        .map_err(|e| format!("discard active batch checkpoint refused: {e}"))?;
    discard_one_checkpoint_unlocked(workspace_dir, &clean)
}

/// Explicitly discards `work/render_batch_active_<node_gpu_stem>.json` for a specific
/// `(node_id, gpu_index)` slot ONLY when `explicit_user_confirmed == true`.
pub fn discard_batch_active_checkpoint_for_gpu(
    workspace_dir: &Path,
    node_id: &str,
    gpu_index: u32,
    explicit_user_confirmed: bool,
) -> Result<(bool, Option<PathBuf>), String> {
    if !explicit_user_confirmed {
        return Err(
            "discard active batch checkpoint refused: explicit --confirm-single-click flag is required"
                .to_string(),
        );
    }
    let stem = canonical_node_gpu_stem(node_id, gpu_index);
    let _live_lock = WorkspaceLiveLock::try_acquire(workspace_dir)?;
    let _gpu_lock = try_acquire_node_gpu_lock(node_id, gpu_index)
        .map_err(|e| format!("discard active batch checkpoint refused: {e}"))?;
    discard_one_checkpoint_unlocked(workspace_dir, &stem)
}

/// Atomically acquires GPU locks for all listed machines before discarding their checkpoints
/// (used by `--discard-active --machine both`).
pub fn discard_batch_active_checkpoints(
    workspace_dir: &Path,
    machines: &[&str],
    explicit_user_confirmed: bool,
) -> Result<Vec<(String, bool, Option<PathBuf>)>, String> {
    if !explicit_user_confirmed {
        return Err(
            "discard active batch checkpoint refused: explicit --confirm-single-click flag is required"
                .to_string(),
        );
    }
    let _live_lock = WorkspaceLiveLock::try_acquire(workspace_dir)?;
    let mut canonical_list = Vec::new();
    for m in machines {
        let clean = canonical_gpu_machine_name(m);
        if !canonical_list.contains(&clean) {
            canonical_list.push(clean);
        }
    }
    let mut held_locks = Vec::with_capacity(canonical_list.len());
    for clean in &canonical_list {
        let lock = GpuMachineLock::try_acquire_for_machine(clean)
            .map_err(|e| format!("discard active batch checkpoint refused for '{clean}': {e}"))?;
        held_locks.push(lock);
    }
    let mut results = Vec::with_capacity(canonical_list.len());
    for clean in canonical_list {
        let (discarded, backup) = discard_one_checkpoint_unlocked(workspace_dir, &clean)?;
        results.push((clean, discarded, backup));
    }
    drop(held_locks);
    Ok(results)
}

pub(crate) fn read_checkpoint(path: &Path) -> Result<Option<BatchActiveCheckpoint>, String> {
    if !path.is_file() {
        return Ok(None);
    }
    load_json::<BatchActiveCheckpoint>(path)
        .map(Some)
        .map_err(|e| format!("corrupt or empty batch checkpoint {}: {e} ({BATCH_DISCARD_HINT})", path.display()))
}

pub(crate) fn write_checkpoint(path: &Path, rec: &BatchActiveCheckpoint) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }
    save_json_atomic(path, rec)
        .map(|_| ())
        .map_err(|e| format!("save {}: {e}", path.display()))
}

pub(crate) fn clear_checkpoint(path: &Path) {
    let _ = fs::remove_file(path);
}

pub(crate) fn build_recipe_for_batch(
    make: &str,
    workflow_sha: String,
    prompt: String,
    seed: u64,
    inputs: Vec<FileRef>,
    role_inputs: Vec<RoleBoundInput>,
) -> Recipe {
    Recipe {
        engine: if make.eq_ignore_ascii_case("still") {
            "comfyui:qwen_image_edit_2511".to_string()
        } else {
            vcue_job::film_recipe_engine_from_roles(&role_inputs).to_string()
        },
        workflow_sha,
        prompt,
        seed,
        inputs,
        role_inputs,
    }
}

fn verify_checkpoint_matches_job_list(
    workspace_dir: &Path,
    active: &BatchActiveCheckpoint,
    jobs: &[RenderBatchJob],
    allow_existing_out: bool,
) -> Result<(), String> {
    let active_out_norm =
        normalize_lexical_path(&resolve_workspace_path(workspace_dir, &active.out));
    let matched = jobs
        .iter()
        .find(|j| {
            normalize_lexical_path(&resolve_workspace_path(workspace_dir, &j.out)) == active_out_norm
        })
        .ok_or_else(|| {
            format!(
                "active batch checkpoint for '{}' (prompt_id='{}') is not present in the current job list; refusing to write stale output ({BATCH_DISCARD_HINT})",
                active.out, active.prompt_id
            )
        })?;
    if !matched.make.eq_ignore_ascii_case(&active.make) || matched.shot_id != active.shot_id {
        return Err(format!(
            "active batch checkpoint for '{}' (make='{}', shot_id={:?}) does not match current job list (make='{}', shot_id={:?}); refusing to write stale output ({BATCH_DISCARD_HINT})",
            active.out, active.make, active.shot_id, matched.make, matched.shot_id
        ));
    }
    let prep = validate_and_prepare_job(workspace_dir, matched, None, None, allow_existing_out)
        .map_err(|e| format!("{e} ({BATCH_DISCARD_HINT})"))?;
    if let (Some(as_), Some(ps)) = (active.steps, prep.steps) {
        if as_ != ps {
            return Err(format!(
                "active batch checkpoint for '{}' (steps={as_}) does not match current job list (steps={ps}); refusing to save stale output ({BATCH_DISCARD_HINT})",
                active.out
            ));
        }
    }
    if prep.workflow_sha != active.workflow_sha
        || prep.seed != active.seed
        || prep.prompt != active.prompt
    {
        return Err(format!(
            "active batch checkpoint for '{}' (seed={}, workflow_sha={}) does not match current job list (seed={}, workflow_sha={}); refusing to save stale output to '{}' ({BATCH_DISCARD_HINT})",
            active.out, active.seed, active.workflow_sha, prep.seed, prep.workflow_sha, active.out
        ));
    }
    Ok(())
}

pub(crate) fn try_resume_active_checkpoint(
    workspace_dir: &Path,
    jobs: &[RenderBatchJob],
    cfg: &RenderBatchQueueConfig,
    endpoint: &str,
    ckpt_path: &Path,
    cancel: &AtomicBool,
) -> Result<(Option<String>, Option<String>), String> {
    let Some(mut active) = read_checkpoint(ckpt_path)? else {
        return Ok((None, None));
    };
    let out_abs = resolve_workspace_path(workspace_dir, &active.out);
    let expected_media = if active.make.eq_ignore_ascii_case("still") {
        ExpectedMediaKind::Png
    } else {
        ExpectedMediaKind::Mp4
    };

    // Case 1: Output file already written on disk, only ProjectV4 registration was interrupted.
    if active.stage == STAGE_OUTPUT_WRITTEN_PENDING_REGISTER && out_abs.is_file() {
        verify_checkpoint_matches_job_list(workspace_dir, &active, jobs, true)?;
        let probed = validate_live_media_file(&out_abs, expected_media, Some(cancel))?;
        let mut selection_note = None;
        if let Some(ref sid) = active.shot_id {
            let recipe = build_recipe_for_batch(
                &active.make,
                active.workflow_sha.clone(),
                active.prompt.clone(),
                active.seed,
                active.inputs.clone(),
                active.role_inputs.clone(),
            );
            selection_note = register_output_in_project(
                workspace_dir,
                &out_abs,
                &active.make,
                &probed,
                sid,
                active.tier.as_deref(),
                recipe,
                active.select,
            )
            .map_err(|e| format!("{e} ({BATCH_DISCARD_HINT})"))?;
        }
        clear_checkpoint(ckpt_path);
        return Ok((Some(active.out), selection_note));
    }

    if out_abs.is_file() && active.shot_id.is_none() {
        clear_checkpoint(ckpt_path);
        return Ok((None, None));
    }

    // Verify active checkpoint matches the current job list BEFORE collecting/writing!
    verify_checkpoint_matches_job_list(workspace_dir, &active, jobs, out_abs.is_file())?;

    // Strict fail-closed server check (matches check_server_still_knows_job):
    // NEVER treat /queue or /history HTTP/network errors as "absent"!
    let queue = LiveComfyAdapter::get_queue(endpoint, endpoint, cfg.timeouts, cancel).map_err(
        |e| {
            format!(
                "fail-closed: batch resume check GET /queue failed for '{}': {e}; keeping checkpoint ({BATCH_DISCARD_HINT})",
                active.prompt_id
            )
        },
    )?;
    let confirmed_present = if !queue.has_queue_fields {
        true
    } else if queue.contains(&active.prompt_id) {
        true
    } else {
        let hist = LiveComfyAdapter::get_history_once(
            endpoint,
            endpoint,
            &active.prompt_id,
            cfg.timeouts,
            cancel,
        )
        .map_err(|e| {
            format!(
                "fail-closed: batch resume check GET /history failed for '{}': {e}; keeping checkpoint ({BATCH_DISCARD_HINT})",
                active.prompt_id
            )
        })?;
        hist.is_some()
    };

    if !confirmed_present {
        if active.stage == STAGE_SUBMISSION_UNCERTAIN {
            return Err(format!(
                "fail-closed: active batch checkpoint '{}' for '{}' is in '{}' state and not yet visible in /queue or /history; keeping checkpoint ({BATCH_DISCARD_HINT})",
                active.prompt_id, active.out, active.stage
            ));
        }
        clear_checkpoint(ckpt_path);
        return Ok((None, None));
    }

    if active.stage == STAGE_SUBMISSION_UNCERTAIN {
        active.stage = STAGE_SUBMISSION_CONFIRMED.to_string();
        write_checkpoint(ckpt_path, &active)?;
    }

    let out = match LiveComfyAdapter::poll_and_download_classified(
        endpoint,
        endpoint,
        &active.prompt_id,
        expected_media,
        cfg.timeouts,
        cancel,
    ) {
        Ok(v) => v,
        Err(LivePollError::ExecutionError(_)) | Err(LivePollError::OutputInvalid(_)) => {
            clear_checkpoint(ckpt_path);
            return Ok((None, None));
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
        Err(LivePollError::Uncertain(m)) => {
            return Err(format!("{m} ({BATCH_DISCARD_HINT})"));
        }
    };

    let (written_abs, probed) = match persist_validated_output_file(
        workspace_dir,
        &active.out,
        &out.bytes,
        expected_media,
        cancel,
    )? {
        PersistBatchOutput::WrittenOrIdentical { out_abs, probed } => (out_abs, probed),
        PersistBatchOutput::CollidedPreserved {
            out_abs,
            preserved_path,
        } => {
            clear_checkpoint(ckpt_path);
            return Err(format!(
                "output '{}' appeared with different contents while batch render ran (original file untouched); generated file preserved at '{}'",
                out_abs.display(),
                preserved_path.display()
            ));
        }
    };

    let mut selection_note = None;
    if let Some(ref sid) = active.shot_id {
        active.stage = STAGE_OUTPUT_WRITTEN_PENDING_REGISTER.to_string();
        write_checkpoint(ckpt_path, &active)?;
        let recipe = build_recipe_for_batch(
            &active.make,
            active.workflow_sha.clone(),
            active.prompt.clone(),
            active.seed,
            active.inputs.clone(),
            active.role_inputs.clone(),
        );
        selection_note = register_output_in_project(
            workspace_dir,
            &written_abs,
            &active.make,
            &probed,
            sid,
            active.tier.as_deref(),
            recipe,
            active.select,
        )
        .map_err(|e| format!("{e} ({BATCH_DISCARD_HINT})"))?;
    }
    clear_checkpoint(ckpt_path);
    Ok((Some(active.out), selection_note))
}
