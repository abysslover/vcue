//! Crash-safe checkpoint persistence and fail-closed resume logic for
//! [`crate::render_batch_queue`].

use crate::render_batch_prepare::{
    persist_validated_output_file, register_output_in_project, validate_and_prepare_job,
    PersistBatchOutput,
};
use crate::render_batch_queue::RenderBatchQueueConfig;
use crate::still_image_correction::normalize_lexical_path;
use crate::v4_live_gpu_lock::{validate_live_media_file, WorkspaceLiveLock};
use crate::v4_pipeline_backends::{resolve_workspace_path, slugify_id};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use vcue_job::{ExpectedMediaKind, GpuMachineLock, LiveComfyAdapter, LivePollError, RenderBatchJob};
use vcue_model::{load_json, save_json_atomic, FileRef, Recipe, RoleBoundInput};

pub(crate) const STAGE_SUBMISSION_UNCERTAIN: &str = "submission_uncertain";
pub(crate) const STAGE_SUBMISSION_CONFIRMED: &str = "submission_confirmed";
pub(crate) const STAGE_OUTPUT_WRITTEN_PENDING_REGISTER: &str = "output_written_pending_register";
pub(crate) const BATCH_DISCARD_HINT: &str = "run with the original job list or clear the checkpoint with: vcue render-batch-queue --discard-active --confirm-single-click";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct BatchActiveCheckpoint {
    pub out: String,
    pub make: String,
    pub prompt_id: String,
    pub endpoint: String,
    pub workflow_sha: String,
    pub prompt: String,
    pub seed: u64,
    pub inputs: Vec<FileRef>,
    #[serde(default)]
    pub role_inputs: Vec<RoleBoundInput>,
    pub shot_id: Option<String>,
    pub tier: Option<String>,
    pub started_at: String,
    #[serde(default)]
    pub stage: String,
}

pub(crate) fn active_checkpoint_path(workspace_dir: &Path, machine: &str) -> PathBuf {
    let clean = slugify_id(machine);
    workspace_dir
        .join("work")
        .join(format!("render_batch_active_{clean}.json"))
}

/// Returns `true` if `work/render_batch_active_<machine>.json` currently exists.
pub fn inspect_batch_active_checkpoint(workspace_dir: &Path, machine: &str) -> Result<bool, String> {
    Ok(active_checkpoint_path(workspace_dir, machine).is_file())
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
    let _live_lock = WorkspaceLiveLock::try_acquire(workspace_dir)?;
    let _gpu_lock = GpuMachineLock::try_acquire_for_machine(machine)
        .map_err(|e| format!("discard active batch checkpoint refused: {e}"))?;
    let path = active_checkpoint_path(workspace_dir, machine);
    if !path.is_file() {
        return Ok((false, None));
    }
    if load_json::<BatchActiveCheckpoint>(&path).is_err() {
        let clean = slugify_id(machine);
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
) -> Result<Option<String>, String> {
    let Some(mut active) = read_checkpoint(ckpt_path)? else {
        return Ok(None);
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
        if let Some(ref sid) = active.shot_id {
            let recipe = build_recipe_for_batch(
                &active.make,
                active.workflow_sha.clone(),
                active.prompt.clone(),
                active.seed,
                active.inputs.clone(),
                active.role_inputs.clone(),
            );
            register_output_in_project(
                workspace_dir,
                &out_abs,
                &active.make,
                &probed,
                sid,
                active.tier.as_deref(),
                recipe,
            )
            .map_err(|e| format!("{e} ({BATCH_DISCARD_HINT})"))?;
        }
        clear_checkpoint(ckpt_path);
        return Ok(Some(active.out));
    }

    if out_abs.is_file() && active.shot_id.is_none() {
        clear_checkpoint(ckpt_path);
        return Ok(None);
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
        return Ok(None);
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
            return Ok(None);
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
        register_output_in_project(
            workspace_dir,
            &written_abs,
            &active.make,
            &probed,
            sid,
            active.tier.as_deref(),
            recipe,
        )
        .map_err(|e| format!("{e} ({BATCH_DISCARD_HINT})"))?;
    }
    clear_checkpoint(ckpt_path);
    Ok(Some(active.out))
}
